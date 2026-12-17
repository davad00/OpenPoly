//! Port of `search_history.py`. Stored as one line in a plain file instead of
//! the original's encrypted metadata store (requirements A4).

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const MAX_SEARCH_HISTORY: usize = 5;
const ENTRY_SEPARATOR: char = ',';
const FIELD_SEPARATOR: char = ':';

/// Python `quote(s, safe='')`: everything but `A-Za-z0-9_.-~` is encoded.
const QUOTE: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchEntry {
    pub query: String,
    pub timestamp: i64,
}

pub struct SearchHistory {
    max: usize,
    entries: Mutex<VecDeque<SearchEntry>>,
    path: Option<PathBuf>,
}

impl SearchHistory {
    pub fn new(max: usize) -> Self {
        Self { max, entries: Mutex::new(VecDeque::new()), path: None }
    }

    /// Loads `path` (missing file = empty); `add` saves back to it.
    pub fn open(path: &Path) -> Self {
        let mut h = Self::new(MAX_SEARCH_HISTORY);
        h.path = Some(path.to_path_buf());
        if let Ok(raw) = std::fs::read_to_string(path) {
            h.load(raw.trim_end_matches(['\r', '\n']));
        }
        h
    }

    /// Replaces the list with the serialised `raw`, skipping malformed entries.
    pub fn load(&self, raw: &str) {
        let mut parsed = Vec::new();
        for chunk in raw.split(ENTRY_SEPARATOR) {
            if chunk.is_empty() {
                continue;
            }
            let Some((ts, encoded)) = chunk.split_once(FIELD_SEPARATOR) else {
                tracing::warn!("Skipping malformed search history entry {chunk:?}: missing timestamp separator");
                continue;
            };
            let query = match percent_decode_str(encoded).decode_utf8() {
                Ok(q) if !q.is_empty() => q.into_owned(),
                _ => {
                    tracing::warn!("Skipping malformed search history entry {chunk:?}");
                    continue;
                }
            };
            match ts.trim().parse::<i64>() {
                Ok(timestamp) => parsed.push(SearchEntry { query, timestamp }),
                Err(err) => tracing::warn!("Skipping malformed search history entry {chunk:?}: {err}"),
            }
        }
        parsed.truncate(self.max);
        *self.entries.lock().unwrap() = parsed.into();
    }

    /// Puts `query` on top, dropping an older copy and the oldest entry past
    /// the limit. Returns the serialised list, or None for a blank query.
    pub fn add(&self, query: &str, timestamp: Option<i64>) -> Option<String> {
        let query = query.trim();
        if query.is_empty() {
            return None;
        }
        let timestamp = timestamp.unwrap_or_else(|| openpoly_core::now_ms() / 1000);
        let mut entries = self.entries.lock().unwrap();
        entries.retain(|e| e.query != query);
        entries.push_front(SearchEntry { query: query.to_string(), timestamp });
        entries.truncate(self.max);
        Some(Self::serialize(&entries))
    }

    /// `add` plus an atomic save to the backing file.
    pub fn record(&self, query: &str) {
        let Some(raw) = self.add(query, None) else { return };
        if let Some(path) = &self.path {
            if let Err(err) = openpoly_core::atomic_write(path, ".search_history.", raw.as_bytes()) {
                tracing::error!("Search history couldn't be saved: {err}");
            }
        }
    }

    /// The original records only page-1, non-empty queries from `standalone`.
    pub fn should_record(page_number: u32, query: Option<&str>, client_name: Option<&str>) -> bool {
        page_number == 1 && query.is_some_and(|q| !q.is_empty()) && client_name == Some("standalone")
    }

    pub fn entries(&self) -> Vec<SearchEntry> {
        self.entries.lock().unwrap().iter().cloned().collect()
    }

    fn serialize(entries: &VecDeque<SearchEntry>) -> String {
        entries
            .iter()
            .map(|e| format!("{}{FIELD_SEPARATOR}{}", e.timestamp, utf8_percent_encode(&e.query, QUOTE)))
            .collect::<Vec<_>>()
            .join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_five_dedupe_newest_first() {
        let h = SearchHistory::new(MAX_SEARCH_HISTORY);
        for (i, q) in ["a", "b", "c", "d", "e", "f"].iter().enumerate() {
            h.add(q, Some(i as i64));
        }
        let qs: Vec<String> = h.entries().into_iter().map(|e| e.query).collect();
        assert_eq!(qs, ["f", "e", "d", "c", "b"]);
        h.add(" c ", Some(10));
        let qs: Vec<String> = h.entries().into_iter().map(|e| e.query).collect();
        assert_eq!(qs, ["c", "f", "e", "d", "b"]);
        assert_eq!(h.add("   ", None), None);
    }

    #[test]
    fn round_trip_with_separators() {
        let h = SearchHistory::new(5);
        let raw = h.add("wood, oak: 4k planks", Some(1700000000)).unwrap();
        assert_eq!(raw, "1700000000:wood%2C%20oak%3A%204k%20planks");
        let h2 = SearchHistory::new(5);
        h2.load(&format!("{raw},garbage,12:,x:abc,5:%FF,7:ok"));
        assert_eq!(
            h2.entries(),
            vec![
                SearchEntry { query: "wood, oak: 4k planks".into(), timestamp: 1700000000 },
                SearchEntry { query: "ok".into(), timestamp: 7 },
            ]
        );
    }

    #[test]
    fn file_persistence_and_record_rule() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("search_history.txt");
        SearchHistory::open(&path).record("brick");
        assert_eq!(SearchHistory::open(&path).entries()[0].query, "brick");
        assert!(SearchHistory::should_record(1, Some("x"), Some("standalone")));
        assert!(!SearchHistory::should_record(2, Some("x"), Some("standalone")));
        assert!(!SearchHistory::should_record(1, Some(""), Some("standalone")));
        assert!(!SearchHistory::should_record(1, Some("x"), Some("blender")));
    }
}
