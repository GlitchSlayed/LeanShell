//! Shallow file lookup for machines without an available search index.
//! Uses only the supplied profile root; never scans a whole drive.

use std::path::Path;

use leanshell_core::file_search::{CANDIDATES, Row, SearchTicket, USER_FOLDERS, excluded};

pub(super) fn scan(ticket: &SearchTicket, words: &[String], profile: &str) -> Vec<Row> {
    if profile.is_empty() || words.is_empty() || ticket.cancelled() {
        return Vec::new();
    }
    let words: Vec<_> = words.iter().map(|word| word.to_lowercase()).collect();
    let mut rows = Vec::new();
    for folder in USER_FOLDERS {
        if ticket.cancelled() {
            return Vec::new();
        }
        let Ok(entries) = std::fs::read_dir(Path::new(profile).join(folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            if ticket.cancelled() {
                return Vec::new();
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            // Match the index's AND semantics rather than a literal phrase:
            // "2024 report" can find "Q32024_bugreporting.pdf".
            let lower = name.to_lowercase();
            if !words.iter().all(|word| lower.contains(word)) {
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
            if !excluded(&row, &ticket.params.exclude) {
                rows.push(row);
                if rows.len() == CANDIDATES {
                    return rows;
                }
            }
        }
    }
    rows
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
