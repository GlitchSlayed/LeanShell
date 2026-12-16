//! Shallow file lookup for machines without an available search index.
//! Uses only the supplied profile root; never scans a whole drive.

use std::path::Path;

use leanshell_core::file_search::{CANDIDATES, Row, SearchTicket, USER_FOLDERS, excluded, excluded_directory};

pub(super) fn scan(ticket: &SearchTicket, words: &[String], profile: &str) -> Vec<Row> {
    if profile.is_empty() || words.is_empty() || ticket.cancelled() {
        return Vec::new();
    }
    let mut roots = Vec::new();
    for folder in USER_FOLDERS {
        if ticket.cancelled() {
            return Vec::new();
        }
        let path = Path::new(profile).join(folder);
        if path
            .to_str()
            .is_none_or(|p| excluded_directory(p, &ticket.params.exclude))
        {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(path) {
            roots.push((entries.fuse(), Vec::new()));
        }
    }

    // Give each directory a turn before one crowded Desktop can use all
    // 100 slots. Count directory entries, not matches: an unrelated folder
    // full of files must not delay every other folder until its final miss.
    let turn = (CANDIDATES / USER_FOLDERS.len()).max(1);
    let words: Vec<_> = words.iter().map(|word| word.to_lowercase()).collect();
    let mut scratch = String::new();
    let mut count = 0;
    'scan: loop {
        let mut advanced = false;
        for (entries, matches) in &mut roots {
            for entry in entries.by_ref().take(turn) {
                advanced = true;
                if ticket.cancelled() {
                    return Vec::new();
                }
                let Ok(entry) = entry else { continue };
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if !matches_words(&name, &words, &mut scratch) {
                    continue;
                }
                let Ok(path) = entry.path().into_os_string().into_string() else {
                    continue;
                };
                let row = Row {
                    path,
                    name,
                    is_folder: entry.file_type().is_ok_and(|kind| kind.is_dir()),
                };
                if excluded(&row, &ticket.params.exclude) {
                    continue;
                }
                matches.push(row);
                count += 1;
                if count == CANDIDATES {
                    break 'scan;
                }
            }
        }
        if !advanced {
            break;
        }
    }

    // Preserve the previous folder order for the ranker's tie breaker.
    let mut rows = Vec::with_capacity(count);
    for (_, mut matches) in roots {
        rows.append(&mut matches);
    }
    rows
}

/// Match all terms regardless of order. Preserve full Unicode case rules
/// without allocating a lowercase String for every ordinary ASCII miss.
fn matches_words(name: &str, words: &[String], scratch: &mut String) -> bool {
    let unicode;
    let lower = if name.is_ascii() {
        scratch.clear();
        scratch.push_str(name);
        scratch.make_ascii_lowercase();
        scratch.as_str()
    } else {
        unicode = name.to_lowercase();
        unicode.as_str()
    };
    words.iter().all(|word| lower.contains(word))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use leanshell_core::file_search::ActiveSearch;

    use super::*;

    #[test]
    fn multiple_terms_and_case_preserve_the_actual_file_path() {
        let root = tempfile::Builder::new().prefix("LeanShell-").tempdir().unwrap();
        let docs = root.path().join("Documents");
        fs::create_dir_all(docs.join("archive")).unwrap();
        fs::write(docs.join("Q32024_bugReporting.pdf"), []).unwrap();
        fs::write(docs.join("archive/2024_report.pdf"), []).unwrap();
        fs::write(docs.join("Q32024.txt"), []).unwrap();
        fs::write(docs.join(".2024_report.txt"), []).unwrap();
        let mut active = ActiveSearch::default();
        let ticket = active.begin("2024 Report", 30, &[], false).unwrap();
        let words = ["2024".into(), "Report".into()];
        let profile = root.path().to_str().unwrap();
        let rows = scan(&ticket, &words, profile);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Q32024_bugReporting.pdf");
        assert_eq!(Path::new(&rows[0].path), docs.join(&rows[0].name));
        active.clear();
        assert!(scan(&ticket, &words, profile).is_empty());
    }

    #[test]
    fn a_busy_desktop_leaves_room_for_the_other_profile_folders() {
        let root = tempfile::Builder::new().prefix("LeanShell-").tempdir().unwrap();
        for &name in USER_FOLDERS {
            let folder = root.path().join(name);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("Report.md"), []).unwrap();
        }
        for i in 0..CANDIDATES {
            fs::write(root.path().join("Desktop").join(format!("old-report-{i}")), []).unwrap();
        }
        let mut active = ActiveSearch::default();
        let ticket = active.begin("report", 30, &[], false).unwrap();
        let rows = scan(&ticket, &["report".into()], root.path().to_str().unwrap());
        assert_eq!(rows.len(), CANDIDATES);
        for &name in USER_FOLDERS {
            assert!(
                rows.iter()
                    .any(|r| Path::new(&r.path).starts_with(root.path().join(name)))
            );
        }
        assert!(Path::new(&rows[0].path).starts_with(root.path().join("Desktop")));
    }

    #[test]
    fn word_filter_preserves_unicode_and_does_not_leak_scratch_between_names() {
        let mut scratch = String::new();
        let words = ["ος".to_string(), "pdf".to_string()];
        assert!(matches_words("DEC ΟΣ file.pdf", &words, &mut scratch));
        assert!(!matches_words("dec.pdf", &words, &mut scratch));
        assert!(matches_words(
            "Q32024_bugReporting.pdf",
            &["report".into(), "2024".into()],
            &mut scratch
        ));
        assert!(!matches_words("old.pdf", &["report".into()], &mut scratch));
    }

    #[test]
    fn excluded_matches_do_not_exhaust_the_candidate_limit() {
        let root = tempfile::Builder::new().prefix("LeanShell-").tempdir().unwrap();
        let desktop = root.path().join("Desktop");
        fs::create_dir_all(&desktop).unwrap();
        for i in 0..CANDIDATES {
            fs::write(desktop.join(format!(".notes-{i}")), []).unwrap();
        }
        let docs = root.path().join("Documents");
        fs::create_dir_all(docs.join("notes-cache")).unwrap();
        fs::write(docs.join("notes.md"), []).unwrap();
        let mut active = ActiveSearch::default();
        let ticket = active.begin("notes", 5, &["notes-cache".into()], false).unwrap();
        let rows = scan(&ticket, &["notes".into()], root.path().to_str().unwrap());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "notes.md");
    }
}
