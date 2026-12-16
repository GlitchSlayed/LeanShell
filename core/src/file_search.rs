//! Asynchronous file-search requests and validation of indexed values.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::FileHit;
use crate::search::{NameMatcher, TopMatches, utf16_ranges};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};

/// Rows fetched per index query before filtering and ranking.
pub const CANDIDATES: usize = 100;
/// Folders under the user profile that hold the user's own files.
pub const USER_FOLDERS: &[&str] = &["Desktop", "Documents", "Downloads", "Pictures", "Videos", "Music"];
/// File types whose icon differs per file, so the icon is cached per path.
const PER_FILE_ICONS: &[&str] = &["exe", "lnk", "ico", "url", "appref-ms"];

pub struct Row {
    pub name: String,
    pub path: String,
    pub is_folder: bool,
}

/// Search providers can reuse a UTF-16 buffer across rows. Only a complete,
/// nonempty value is usable as a file name, URL or item type. The byte count
/// excludes the terminator. Never repair invalid units into a different path.
pub fn indexed_text(complete: bool, byte_len: usize, buffer: &[u16]) -> Option<String> {
    if !complete || byte_len == 0 || !byte_len.is_multiple_of(size_of::<u16>()) {
        return None;
    }
    let len = byte_len / size_of::<u16>();
    if buffer.get(len) != Some(&0) || buffer[..len].contains(&0) {
        return None;
    }
    String::from_utf16(&buffer[..len]).ok()
}

/// Repeated text does not mean the same request: an old first pass could
/// arrive after typing A → B → A.
#[derive(Debug)]
pub struct FileRequest {
    pub query: String,
    pub limit: usize,
    pub exclude: Arc<[String]>,
    pub everything: bool,
}

/// An immutable request and a one-way cancellation flag in the same allocation.
/// The provider and both of its replies share this ticket with the launcher.
#[derive(Debug)]
pub struct SearchTicket {
    pub params: FileRequest,
    cancelled: AtomicBool,
}

impl SearchTicket {
    /// A work-saving hint, not a publication barrier. The launcher always
    /// compares ticket identity on receipt, including after cancellation.
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

#[derive(Default)]
pub struct ActiveSearch {
    current: Option<Arc<SearchTicket>>,
}

impl Drop for ActiveSearch {
    fn drop(&mut self) {
        self.clear();
    }
}

impl ActiveSearch {
    /// Publish only changed requests. The worker shares the same allocation so
    /// neither its first pass, second pass nor icon delivery needs a query copy.
    pub fn begin(
        &mut self,
        query: &str,
        limit: usize,
        exclude: &[String],
        everything: bool,
    ) -> Option<Arc<SearchTicket>> {
        let previous = self.current.as_ref().map(|ticket| &ticket.params);
        let same_exclusions = previous.filter(|p| p.exclude.as_ref() == exclude);
        if same_exclusions.is_some_and(|p| p.query == query && p.limit == limit && p.everything == everything) {
            return None;
        }
        let request = Arc::new(SearchTicket {
            params: FileRequest {
                query: query.into(),
                limit,
                exclude: same_exclusions.map_or_else(|| Arc::from(exclude), |p| Arc::clone(&p.exclude)),
                everything,
            },
            cancelled: AtomicBool::new(false),
        });
        self.clear();
        self.current = Some(Arc::clone(&request));
        Some(request)
    }

    /// Each outstanding response holds a strong reference, so its identity cannot
    /// be reused for a different request even after the visible query is cleared.
    pub fn accepts(&self, request: &Arc<SearchTicket>) -> bool {
        self.current.as_ref().is_some_and(|p| Arc::ptr_eq(p, request))
    }

    pub fn clear(&mut self) {
        if let Some(old) = self.current.take() {
            old.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

/// Drops noise, then orders by name match, user folders, path depth and recency.
/// `passes` holds the rows of each query, each newest first.
pub fn rank(passes: &[Vec<Row>], request: &FileRequest, profile: &str, matcher: &mut NameMatcher) -> Vec<FileHit> {
    rank_rows(passes, request, profile, matcher, Order::NewestFirst)
}

/// Filesystem enumeration has no recency guarantee. For the shallow fallback,
/// prefer an exact filename or stem, then score names without a timestamp bonus.
pub fn rank_profile(rows: Vec<Row>, request: &FileRequest, profile: &str, matcher: &mut NameMatcher) -> Vec<FileHit> {
    rank_rows(&[rows], request, profile, matcher, Order::Directory)
}

#[derive(Clone, Copy)]
enum Order {
    NewestFirst,
    Directory,
}

fn rank_rows(
    passes: &[Vec<Row>],
    request: &FileRequest,
    profile: &str,
    matcher: &mut NameMatcher,
    order: Order,
) -> Vec<FileHit> {
    if request.limit == 0 || request.query.trim().is_empty() {
        return Vec::new();
    }
    let pattern = Pattern::parse(&request.query, CaseMatching::Ignore, Normalization::Smart);
    let word_count = request.query.split_whitespace().count();
    // Only a second index pass can overlap a previous pass. Keep the first
    // valid path even if its second occurrence has different metadata.
    let mut seen = (passes.len() > 1).then(HashSet::new);
    let mut scored = TopMatches::new(request.limit);
    const USER_FOLDER_BONUS: i64 = 40;
    for rows in passes {
        // Normalize recency across the 500-row Everything and 100-row index passes.
        let per = rows.len().max(CANDIDATES);
        for (position, row) in rows.iter().enumerate() {
            if let Some(seen) = &mut seen
                && (excluded(row, &request.exclude) || !seen.insert(row.path.as_str()))
            {
                continue;
            }
            let Some((name_score, indices)) = matcher.score_indices(&pattern, &row.name, word_count) else {
                continue;
            };
            let (priority, recency) = match order {
                Order::NewestFirst => (0, (CANDIDATES - position * CANDIDATES / per) as i64 / 4),
                Order::Directory => {
                    let query = request.query.trim();
                    let exact = if same_component(&row.name, query) {
                        2
                    } else if !row.is_folder
                        && row
                            .name
                            .rsplit_once('.')
                            .is_some_and(|(stem, _)| same_component(stem, query))
                    {
                        1
                    } else {
                        0
                    };
                    (exact, 0)
                }
            };
            let base = i64::from(name_score) + recency;
            if !scored.would_accept(&(priority, base + USER_FOLDER_BONUS)) {
                continue;
            }
            let (user_folder, depth) = location(&row.path, profile);
            let score = base + if user_folder { USER_FOLDER_BONUS } else { 0 } - 4 * depth.min(10) as i64;
            if !scored.would_accept(&(priority, score)) || (seen.is_none() && excluded(row, &request.exclude)) {
                continue;
            }
            // Matcher scratch is reused on the next row. Save UTF-16 highlights
            // only on admission; leave names and paths borrowed until the end.
            scored.consider((priority, score), || (row, utf16_ranges(&row.name, indices)));
        }
    }
    scored
        .into_values()
        .map(|(row, highlights)| FileHit {
            name: row.name.clone(),
            path: row.path.clone(),
            is_folder: row.is_folder,
            highlights,
            icon_key: icon_key(row),
        })
        .collect()
}

const SEPARATORS: [char; 2] = ['\\', '/'];

/// Split Windows paths the same way on a portable test host. A dotted item
/// is always hidden. Configured folder exclusions do not hide a same-named file.
pub fn excluded(row: &Row, exclude: &[String]) -> bool {
    is_excluded(&row.path, exclude) || (row.is_folder && exclude.iter().any(|folder| same_component(folder, &row.name)))
}

fn is_excluded(path: &str, exclude: &[String]) -> bool {
    let mut components = path.trim_end_matches(SEPARATORS).rsplit(SEPARATORS);
    components.next().is_some_and(|name| name.starts_with('.'))
        || components.any(|part| excluded_component(part, exclude))
}

/// Check a profile root before enumerating it. Unlike a same-named file,
/// the final component of a directory is itself covered by exclusions.
pub fn excluded_directory(path: &str, exclude: &[String]) -> bool {
    path.trim_end_matches(SEPARATORS)
        .split(SEPARATORS)
        .any(|part| excluded_component(part, exclude))
}

fn excluded_component(part: &str, exclude: &[String]) -> bool {
    part.starts_with('.') || exclude.iter().any(|folder| same_component(folder, part))
}

fn same_component(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
        || (!a.is_ascii()
            && !b.is_ascii()
            && a.chars()
                .flat_map(char::to_lowercase)
                .eq(b.chars().flat_map(char::to_lowercase)))
}

/// Only whole path components contribute to the profile bonus. In particular
/// C:\Users\meDownloads must never match C:\Users\me + Downloads.
fn location(path: &str, profile: &str) -> (bool, usize) {
    let profile = profile.trim_end_matches(SEPARATORS);
    let mut components = path.split(SEPARATORS);
    if profile.is_empty()
        || !profile
            .split(SEPARATORS)
            .all(|wanted| components.next().is_some_and(|part| same_component(wanted, part)))
    {
        return (false, path.matches(SEPARATORS).count());
    }
    let top = components.next().unwrap_or_default();
    let in_user_folder = USER_FOLDERS.iter().any(|folder| top.eq_ignore_ascii_case(folder))
        || top.eq_ignore_ascii_case("OneDrive")
        || top
            .get(.."OneDrive - ".len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("OneDrive - "));
    (in_user_folder, components.count())
}

fn icon_key(row: &Row) -> String {
    if row.is_folder {
        return "file:<folder>".into();
    }
    let ext = row
        .path
        .rsplit(SEPARATORS)
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map_or("", |(_, ext)| ext)
        .to_lowercase();
    if PER_FILE_ICONS.contains(&ext.as_str()) {
        format!("file:{}", row.path.to_lowercase())
    } else {
        format!("file:.{ext}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_order_does_not_hide_an_exact_name_or_stem() {
        let mut rows: Vec<_> = (0..97)
            .map(|i| Row {
                name: format!("report-{i}.txt"),
                path: format!("D:/user/Desktop/report-{i}.txt"),
                is_folder: false,
            })
            .collect();
        for (name, is_folder) in [("report.old", true), ("Report.pdf", false), ("REPORT", false)] {
            rows.push(Row {
                name: name.into(),
                path: format!("D:/user/Documents/{name}"),
                is_folder,
            });
        }
        let request = FileRequest {
            query: "report".into(),
            limit: 2,
            everything: false,
            exclude: Arc::default(),
        };
        let hits = rank_profile(rows, &request, "D:/user", &mut NameMatcher::new());
        assert_eq!(
            hits.iter().map(|hit| hit.name.as_str()).collect::<Vec<_>>(),
            ["REPORT", "Report.pdf"]
        );
    }

    #[test]
    fn skip_excluded_roots_before_opening_them_but_keep_like_named_files() {
        let exclude = ["Documents".to_owned(), "café".to_owned()];
        for path in [
            r"C:\Users\Demo\DOCUMENTS",
            "home/name/Documents/",
            "home/.old/Desktop",
            "d:/CAFÉ/sub",
        ] {
            assert!(excluded_directory(path, &exclude), "{path}");
        }
        assert!(!excluded_directory(r"C:\Users\Demo\My Documents", &exclude));
        let row = Row {
            name: "Documents".into(),
            path: "d:/Downloads/Documents".into(),
            is_folder: false,
        };
        assert!(!excluded(&row, &exclude));
        assert!(excluded(&Row { is_folder: true, ..row }, &exclude));
    }

    #[test]
    fn late_profile_hits_displace_earlier_candidates_but_equal_scores_do_not() {
        let mut rows: Vec<_> = (0..500)
            .map(|index| Row {
                name: "same.txt".into(),
                path: format!(r"D:\archive\{index}\same.txt"),
                is_folder: false,
            })
            .collect();
        for i in [498, 499] {
            rows[i].path = format!(r"C:\Users\me\Desktop\{i}\same.txt");
        }
        let request = FileRequest {
            query: "same".into(),
            limit: 1,
            everything: true,
            exclude: Arc::default(),
        };
        let hits = rank(&[rows], &request, r"c:\users\me", &mut NameMatcher::new());
        assert_eq!(hits[0].path, r"C:\Users\me\Desktop\498\same.txt");
    }

    #[test]
    fn ranks_word_starts_above_matches_inside_names() {
        let row = |name: &str| Row {
            name: name.into(),
            path: format!(r"C:\Users\me\Downloads\{name}"),
            is_folder: false,
        };
        let request = Arc::new(FileRequest {
            query: "setup".into(),
            limit: 5,
            exclude: Arc::from(Vec::new()),
            everything: false,
        });
        // Both are the newest row of their query; the word start wins.
        let passes = vec![vec![row("setup.exe")], vec![row("rsetup.exe")]];
        let hits = rank(&passes, &request, r"c:\users\me", &mut NameMatcher::new());
        let names: Vec<&str> = hits.iter().map(|hit| hit.name.as_str()).collect();
        assert_eq!(names, ["setup.exe", "rsetup.exe"]);
        assert_eq!(hits[1].highlights, vec![(1, 5)]);
    }

    #[test]
    fn excludes_noise_folders() {
        let exclude: Vec<String> = vec!["node_modules".into(), "AppData".into()];
        assert!(is_excluded(r"C:\Users\me\code\app\node_modules\x\README.md", &exclude));
        assert!(is_excluded(r"C:\Users\me\appdata\Local\x.txt", &exclude));
        assert!(is_excluded(r"C:\Users\me\.git\config", &exclude));
        assert!(is_excluded(r"C:\Users\me\.claude.json.backup", &exclude));
        assert!(!is_excluded(r"C:\Users\me\Documents\resume.pdf", &exclude));
    }

    #[test]
    fn locates_user_folders() {
        let profile = r"c:\users\me";
        assert_eq!(location(r"C:\Users\me\Downloads\a.pdf", profile), (true, 1));
        assert_eq!(location(r"C:\Users\me\OneDrive - Work\Docs\a.pdf", profile), (true, 2));
        assert_eq!(location(r"C:\Users\me\code\proj\src\a.rs", profile), (false, 3));
    }

    #[test]
    fn ranks_user_files_above_deep_matches() {
        let rows = vec![
            Row {
                name: "resume.txt".into(),
                path: r"C:\Users\me\code\a\b\c\d\resume.txt".into(),
                is_folder: false,
            },
            Row {
                name: "Resume.pdf".into(),
                path: r"C:\Users\me\Downloads\Resume.pdf".into(),
                is_folder: false,
            },
        ];
        let request = Arc::new(FileRequest {
            query: "resume".into(),
            limit: 5,
            exclude: Arc::from(Vec::new()),
            everything: false,
        });
        let hits = rank(&[rows], &request, r"c:\users\me", &mut NameMatcher::new());
        assert_eq!(hits[0].path, r"C:\Users\me\Downloads\Resume.pdf");
        assert_eq!(hits[0].highlights, vec![(0, 6)]);
        assert_eq!(hits[0].icon_key, "file:.pdf");
    }

    #[test]
    fn profiles_match_components_instead_of_string_prefixes() {
        let profile = r"C:\Users\Me\";
        for path in [
            r"C:\Users\meDownloads\x",
            r"C:\Users\me\OneDriveBackup\x",
            r"C:\Users\me2\Downloads\x",
        ] {
            assert!(!location(path, profile).0, "{path}");
        }
        assert_eq!(location("C:/USERS/me/desktop/x", profile), (true, 1));
        assert_eq!(
            location(r"\\server\share\Éva\Pictures\x", "//server/share/éva"),
            (true, 1)
        );
        assert!(!location(r"Downloads\x", "").0);
    }

    #[test]
    fn exclusions_use_both_separators_and_only_folder_names() {
        let exclude = vec!["target".into(), "Réservé".into()];
        assert!(is_excluded(r"C:/a\tArGeT/tmp.txt", &exclude));
        assert!(is_excluded("//server/share/RÉSERVÉ/tmp.txt", &exclude));
        assert!(is_excluded("//server/.cache/file", &[]));
        let mut row = Row {
            path: "C:/a/target".into(),
            name: "target".into(),
            is_folder: false,
        };
        assert!(!excluded(&row, &exclude));
        row.is_folder = true;
        assert!(excluded(&row, &exclude));
        assert_eq!(icon_key(&row), "file:<folder>");
        row.is_folder = false;
        row.path = r"C:\a.b\target".into();
        assert_eq!(icon_key(&row), "file:.");
        row.path = r"C:\a.b\Target.EXE".into();
        assert_eq!(icon_key(&row), r"file:c:\a.b\target.exe");
    }

    #[test]
    fn repeated_passes_keep_one_hit_and_utf16_ranges() {
        let row = || Row {
            path: "C:/a/😀note.txt".into(),
            name: "😀note.txt".into(),
            is_folder: false,
        };
        let passes = [vec![row()], vec![row()]];
        let mut request = FileRequest {
            query: "note".into(),
            limit: 5,
            exclude: Arc::default(),
            everything: false,
        };
        let mut matcher = NameMatcher::new();
        let hits = rank(&passes, &request, "", &mut matcher);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].highlights, vec![(2, 4)]);
        request.limit = 0;
        assert!(rank(&passes, &request, "", &mut matcher).is_empty());
        request.query = " ".into();
        request.limit = 5;
        assert!(rank(&passes, &request, "", &mut matcher).is_empty());
    }

    #[test]
    fn missing_or_truncated_columns_cannot_reuse_a_previous_rows_text() {
        let buffer: Vec<_> = "Directory".encode_utf16().chain([0]).collect();
        assert_eq!(indexed_text(true, 18, &buffer).as_deref(), Some("Directory"));
        assert_eq!(indexed_text(false, 18, &buffer), None);
        for invalid_len in [0, 17, 16, 20, 2048, usize::MAX - 1] {
            assert_eq!(indexed_text(true, invalid_len, &buffer), None);
        }
    }

    #[test]
    fn indexed_names_require_complete_utf16_without_interior_nuls() {
        let name = "Résumé 📁.txt";
        let buffer: Vec<_> = name.encode_utf16().chain([0, 7, 8]).collect();
        assert_eq!(
            indexed_text(true, (buffer.len() - 3) * 2, &buffer).as_deref(),
            Some(name)
        );
        assert_eq!(indexed_text(true, 2, &[0xd83d, 0]), None);
        assert_eq!(indexed_text(true, 4, &[65, 0, 0]), None);
        assert_eq!(indexed_text(true, 2, &[65]), None);
        assert_eq!(indexed_text(true, 2, &[]), None);
    }

    #[test]
    fn repeated_requests_survive_but_replaced_cleared_and_dropped_work_stops() {
        let mut active = ActiveSearch::default();
        let first = active.begin("notes", 5, &[], false).unwrap();
        assert!(active.begin("notes", 5, &[], false).is_none());
        assert!(!first.cancelled());
        let second = active.begin("notes", 30, &[], false).unwrap();
        assert!(first.cancelled());
        assert!(!second.cancelled());
        active.clear();
        assert!(second.cancelled());
        let last = active.begin("notes", 30, &[], false).unwrap();
        drop(active);
        assert!(last.cancelled());
    }

    #[test]
    fn old_results_cannot_reappear_after_retyping_the_same_text() {
        let mut search = ActiveSearch::default();
        let first = search.begin("invoice", 5, &[], true).unwrap();
        assert!(search.accepts(&first));
        assert!(search.begin("invoice", 5, &[], true).is_none());
        let other = search.begin("receipt", 5, &[], true).unwrap();
        assert!(!search.accepts(&first));
        let repeat = search.begin("invoice", 5, &[], true).unwrap();
        assert!(!search.accepts(&first));
        assert!(!search.accepts(&other));
        assert!(search.accepts(&repeat));
        assert!(search.accepts(&Arc::clone(&repeat)));
        search.clear();
        assert!(!search.accepts(&repeat));
        assert!(search.begin("invoice", 5, &[], true).is_some());
        assert!(!search.accepts(&repeat));
    }

    #[test]
    fn switching_scope_provider_or_exclusions_invalidates_the_previous_request() {
        let mut search = ActiveSearch::default();
        let exclusions = vec!["node_modules".into()];
        let mixed = search.begin("notes", 5, &exclusions, true).unwrap();
        let only = search.begin("notes", 30, &exclusions, true).unwrap();
        assert!(!search.accepts(&mixed));
        assert!(Arc::ptr_eq(&mixed.params.exclude, &only.params.exclude));
        let native = search.begin("notes", 30, &exclusions, false).unwrap();
        assert!(!search.accepts(&only));
        let changed = search.begin("notes", 30, &[], false).unwrap();
        assert!(!search.accepts(&native));
        assert!(search.accepts(&changed));
        assert!(changed.params.exclude.is_empty());
    }
}
