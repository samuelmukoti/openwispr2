//! Local dictation history as a JSON-lines file (`history.jsonl`), one
//! [`HistoryEntry`] per line, oldest first.
//!
//! - Appends are skipped entirely when history is disabled.
//! - The file is capped at `maxEntries`. When an append would exceed the cap,
//!   the file is rewritten atomically with only the newest entries.
//! - Unparseable lines (e.g. a write cut off by a crash) are skipped when
//!   reading and dropped on the next rewrite.
//!
//! Transcript text is never logged.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::settings::{write_atomic, HistorySettings};
pub use crate::traits::HistoryEntry;
use crate::traits::HistorySink;

/// JSON-lines history store. All operations are serialized by an internal
/// lock, so one store can be shared across threads.
#[derive(Debug)]
pub struct HistoryStore {
    path: PathBuf,
    settings: Mutex<HistorySettings>,
}

impl HistoryStore {
    pub fn new(path: impl Into<PathBuf>, settings: HistorySettings) -> Self {
        Self {
            path: path.into(),
            settings: Mutex::new(settings),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Applies changed `history` settings. A lower cap takes effect on the
    /// next append. Disabling does not delete existing entries; call
    /// [`clear`](Self::clear) for that.
    pub fn set_settings(&self, settings: HistorySettings) {
        *self.lock() = settings;
    }

    pub fn settings(&self) -> HistorySettings {
        *self.lock()
    }

    /// Records `entry`. Does nothing when history is disabled.
    pub fn append(&self, entry: &HistoryEntry) -> io::Result<()> {
        let settings = self.lock();
        if !settings.enabled {
            return Ok(());
        }
        let max = settings.max_entries;

        let bytes = read_or_empty(&self.path)?;
        let existing = parse_entries(&bytes);
        if existing.len() >= max {
            // Over the cap: keep the newest `max - 1` plus the new entry.
            // `keep < existing.len()` because `existing.len() >= max`.
            let keep = max.saturating_sub(1);
            let mut entries: Vec<&HistoryEntry> =
                existing.iter().skip(existing.len() - keep).collect();
            if max > 0 {
                entries.push(entry);
            }
            return write_entries(&self.path, entries);
        }

        let mut line = Vec::new();
        // Terminate a line cut off by an earlier crash so it doesn't absorb
        // this entry.
        if bytes.last().is_some_and(|b| *b != b'\n') {
            line.push(b'\n');
        }
        serde_json::to_writer(&mut line, entry)?;
        line.push(b'\n');
        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(&line)?;
        file.sync_data()
    }

    /// All entries, oldest first. A missing file is an empty history.
    pub fn list(&self) -> io::Result<Vec<HistoryEntry>> {
        let _guard = self.lock();
        Ok(parse_entries(&read_or_empty(&self.path)?))
    }

    /// Removes the entry with `id`. Returns `false` if there was none.
    pub fn delete(&self, id: &str) -> io::Result<bool> {
        let _guard = self.lock();
        let entries = parse_entries(&read_or_empty(&self.path)?);
        let before = entries.len();
        let kept: Vec<&HistoryEntry> = entries.iter().filter(|e| e.id != id).collect();
        if kept.len() == before {
            return Ok(false);
        }
        write_entries(&self.path, kept)?;
        Ok(true)
    }

    /// Deletes every entry (removes the file).
    pub fn clear(&self) -> io::Result<()> {
        let _guard = self.lock();
        match fs::remove_file(&self.path) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HistorySettings> {
        self.settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl HistorySink for HistoryStore {
    fn append(&self, entry: &HistoryEntry) -> io::Result<()> {
        HistoryStore::append(self, entry)
    }
}

fn read_or_empty(path: &Path) -> io::Result<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err),
    }
}

fn parse_entries(bytes: &[u8]) -> Vec<HistoryEntry> {
    let mut entries = Vec::new();
    let mut skipped = 0usize;
    for line in bytes.split(|b| *b == b'\n') {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice(line) {
            Ok(entry) => entries.push(entry),
            Err(_) => skipped += 1,
        }
    }
    if skipped > 0 {
        tracing::warn!(skipped, "skipped unreadable history lines");
    }
    entries
}

fn write_entries<'a>(
    path: &Path,
    entries: impl IntoIterator<Item = &'a HistoryEntry>,
) -> io::Result<()> {
    let mut bytes = Vec::new();
    for entry in entries {
        serde_json::to_writer(&mut bytes, entry)?;
        bytes.push(b'\n');
    }
    write_atomic(path, &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::InsertOutcome;

    fn entry(id: &str) -> HistoryEntry {
        HistoryEntry {
            id: id.into(),
            timestamp: 1_700_000_000_000,
            text: format!("Text {id}. "),
            raw_text: format!("text {id}"),
            engine: "local".into(),
            duration_ms: 1500,
            outcome: InsertOutcome::Pasted,
        }
    }

    fn ids(store: &HistoryStore) -> Vec<String> {
        store.list().unwrap().into_iter().map(|e| e.id).collect()
    }

    fn store(dir: &tempfile::TempDir, max_entries: usize) -> HistoryStore {
        HistoryStore::new(
            dir.path().join("history.jsonl"),
            HistorySettings {
                enabled: true,
                max_entries,
            },
        )
    }

    #[test]
    fn missing_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(store(&dir, 10).list().unwrap().is_empty());
    }

    #[test]
    fn append_and_list_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir, 10);
        let mut copied = entry("b");
        copied.outcome = InsertOutcome::CopiedOnly {
            reason: "blocked".into(),
        };
        s.append(&entry("a")).unwrap();
        s.append(&copied).unwrap();
        assert_eq!(s.list().unwrap(), vec![entry("a"), copied]);

        // Another store on the same file sees the same entries.
        assert_eq!(ids(&store(&dir, 10)), ["a", "b"]);
        let raw = fs::read_to_string(s.path()).unwrap();
        assert_eq!(raw.lines().count(), 2);
        assert!(raw.contains("\"rawText\""));
    }

    #[test]
    fn cap_is_enforced() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir, 3);
        for id in ["1", "2", "3", "4", "5"] {
            s.append(&entry(id)).unwrap();
        }
        assert_eq!(ids(&s), ["3", "4", "5"]);
        let raw = fs::read_to_string(s.path()).unwrap();
        assert_eq!(raw.lines().count(), 3);
        // No temp files left behind by the rewrite.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn lowering_the_cap_trims_on_next_append() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir, 10);
        for id in ["1", "2", "3", "4"] {
            s.append(&entry(id)).unwrap();
        }
        s.set_settings(HistorySettings {
            enabled: true,
            max_entries: 2,
        });
        s.append(&entry("5")).unwrap();
        assert_eq!(ids(&s), ["4", "5"]);
    }

    #[test]
    fn zero_cap_keeps_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir, 0);
        s.append(&entry("1")).unwrap();
        assert!(s.list().unwrap().is_empty());
    }

    #[test]
    fn disabled_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let s = HistoryStore::new(
            dir.path().join("history.jsonl"),
            HistorySettings {
                enabled: false,
                max_entries: 10,
            },
        );
        s.append(&entry("1")).unwrap();
        assert!(!s.path().exists());

        // Through the trait object as the pipeline uses it.
        let sink: &dyn HistorySink = &s;
        sink.append(&entry("2")).unwrap();
        assert!(!s.path().exists());
    }

    #[test]
    fn disabling_keeps_existing_entries() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir, 10);
        s.append(&entry("1")).unwrap();
        s.set_settings(HistorySettings {
            enabled: false,
            max_entries: 10,
        });
        s.append(&entry("2")).unwrap();
        assert_eq!(ids(&s), ["1"]);
    }

    #[test]
    fn delete_removes_only_that_entry() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir, 10);
        for id in ["1", "2", "3"] {
            s.append(&entry(id)).unwrap();
        }
        assert!(s.delete("2").unwrap());
        assert_eq!(ids(&s), ["1", "3"]);
        assert!(!s.delete("missing").unwrap());
        assert_eq!(ids(&s), ["1", "3"]);
    }

    #[test]
    fn clear_removes_everything() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir, 10);
        s.append(&entry("1")).unwrap();
        s.clear().unwrap();
        assert!(s.list().unwrap().is_empty());
        assert!(!s.path().exists());
        // Clearing an already-empty history is fine.
        s.clear().unwrap();
        s.append(&entry("2")).unwrap();
        assert_eq!(ids(&s), ["2"]);
    }

    #[test]
    fn corrupt_and_truncated_lines_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let s = store(&dir, 10);
        s.append(&entry("1")).unwrap();
        // Simulate a crash mid-write: partial line without a newline.
        let mut file = OpenOptions::new().append(true).open(s.path()).unwrap();
        file.write_all(b"{\"id\":\"broken\",\"tim").unwrap();
        drop(file);
        assert_eq!(ids(&s), ["1"]);

        s.append(&entry("2")).unwrap();
        assert_eq!(ids(&s), ["1", "2"]);
    }

    #[test]
    fn creates_parent_directory() {
        let dir = tempfile::tempdir().unwrap();
        let s = HistoryStore::new(
            dir.path().join("data").join("history.jsonl"),
            HistorySettings::default(),
        );
        s.append(&entry("1")).unwrap();
        assert_eq!(ids(&s), ["1"]);
    }
}
