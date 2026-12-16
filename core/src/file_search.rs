//! Asynchronous file-search requests and validation of indexed values.

use std::sync::Arc;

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

#[derive(Default)]
pub struct ActiveSearch {
    current: Option<Arc<FileRequest>>,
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
    ) -> Option<Arc<FileRequest>> {
        let previous = self.current.as_ref();
        let same_exclusions = previous.filter(|p| p.exclude.as_ref() == exclude);
        if same_exclusions.is_some_and(|p| p.query == query && p.limit == limit && p.everything == everything) {
            return None;
        }
        let request = Arc::new(FileRequest {
            query: query.into(),
            limit,
            exclude: same_exclusions.map_or_else(|| Arc::from(exclude), |p| Arc::clone(&p.exclude)),
            everything,
        });
        self.current = Some(Arc::clone(&request));
        Some(request)
    }

    /// Each outstanding response holds a strong reference, so its identity cannot
    /// be reused for a different request even after the visible query is cleared.
    pub fn accepts(&self, request: &Arc<FileRequest>) -> bool {
        self.current.as_ref().is_some_and(|p| Arc::ptr_eq(p, request))
    }

    pub fn clear(&mut self) {
        self.current = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(Arc::ptr_eq(&mixed.exclude, &only.exclude));
        let native = search.begin("notes", 30, &exclusions, false).unwrap();
        assert!(!search.accepts(&only));
        let changed = search.begin("notes", 30, &[], false).unwrap();
        assert!(!search.accepts(&native));
        assert!(search.accepts(&changed));
        assert!(changed.exclude.is_empty());
    }
}
