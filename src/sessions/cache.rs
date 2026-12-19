use crate::sessions::claude::{IndexEntryMeta, ParsedTranscript};
use crate::sessions::AiSession;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileFingerprint {
    pub modified: Option<SystemTime>,
    pub len: u64,
}

impl FileFingerprint {
    pub fn from_path(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
        })
    }
}

/// Tracks both the primary SQLite database file and its `-wal` journal so live WAL
/// writes invalidate the cache even before SQLite checkpoints back into `opencode.db`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DbFingerprint {
    pub db: FileFingerprint,
    pub wal: Option<FileFingerprint>,
}

impl DbFingerprint {
    pub fn from_db_path(db_path: &Path) -> Option<Self> {
        let db = FileFingerprint::from_path(db_path)?;
        let mut wal_os = db_path.as_os_str().to_os_string();
        wal_os.push("-wal");
        let wal_path = PathBuf::from(wal_os);
        let wal = FileFingerprint::from_path(&wal_path);
        Some(Self { db, wal })
    }
}

#[derive(Debug, Default)]
pub struct SessionCache {
    pub(crate) claude_transcripts: HashMap<PathBuf, (FileFingerprint, ParsedTranscript)>,
    pub(crate) claude_indices: HashMap<PathBuf, (FileFingerprint, HashMap<String, IndexEntryMeta>)>,
    pub(crate) codex_rollouts: HashMap<PathBuf, (FileFingerprint, AiSession)>,
    pub(crate) opencode_dbs: HashMap<PathBuf, (DbFingerprint, Vec<AiSession>)>,
    pub(crate) opencode_legacy: HashMap<PathBuf, (FileFingerprint, AiSession)>,
    pub(crate) antigravity_transcripts: HashMap<PathBuf, (FileFingerprint, AiSession)>,

    #[cfg(test)]
    pub hits: usize,
    #[cfg(test)]
    pub misses: usize,
}

impl SessionCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn record_hit(&mut self) {
        #[cfg(test)]
        {
            self.hits += 1;
        }
    }

    pub(crate) fn record_miss(&mut self) {
        #[cfg(test)]
        {
            self.misses += 1;
        }
    }

    /// Removes cache entries whose backing files have been deleted from disk.
    pub fn prune_missing(&mut self) {
        self.claude_transcripts.retain(|p, _| p.is_file());
        self.claude_indices.retain(|p, _| p.is_file());
        self.codex_rollouts.retain(|p, _| p.is_file());
        self.opencode_dbs.retain(|p, _| p.is_file());
        self.opencode_legacy.retain(|p, _| p.is_file());
        self.antigravity_transcripts.retain(|p, _| p.is_file());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProfileStore;
    use crate::sessions::{scan_all_sessions_cached, SessionTool};
    use rusqlite::Connection;
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn claude_jsonl_cache_hits_when_unchanged_and_invalidates_on_append() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();
        let proj_dir = paths.claude_config.join("projects").join("-workspace-app");
        fs::create_dir_all(&proj_dir).unwrap();
        let file = proj_dir.join("sess-cache.jsonl");

        let line1 = json!({
            "type": "user",
            "sessionId": "sess-cache",
            "cwd": "/workspace/app",
            "timestamp": "2026-12-12T08:00:00Z",
            "message": { "role": "user", "content": "First prompt" }
        })
        .to_string();
        fs::write(&file, format!("{line1}\n")).unwrap();

        let mut cache = SessionCache::new();
        let s1 = scan_all_sessions_cached(&store, None, Some(SessionTool::Claude), &[], &mut cache);
        assert_eq!(s1.len(), 1);
        assert_eq!(s1[0].last_prompt.as_deref(), Some("First prompt"));
        assert_eq!(cache.misses, 1);
        assert_eq!(cache.hits, 0);

        // Second scan without file modification must hit cache
        let s2 = scan_all_sessions_cached(&store, None, Some(SessionTool::Claude), &[], &mut cache);
        assert_eq!(s2.len(), 1);
        assert_eq!(cache.misses, 1);
        assert_eq!(cache.hits, 1);

        // Appending a second prompt changes byte length -> cache miss & fresh content
        let line2 = json!({
            "type": "user",
            "sessionId": "sess-cache",
            "cwd": "/workspace/app",
            "timestamp": "2026-12-12T08:01:00Z",
            "message": { "role": "user", "content": "Second prompt" }
        })
        .to_string();
        fs::write(&file, format!("{line1}\n{line2}\n")).unwrap();

        let s3 = scan_all_sessions_cached(&store, None, Some(SessionTool::Claude), &[], &mut cache);
        assert_eq!(s3[0].last_prompt.as_deref(), Some("Second prompt"));
        assert_eq!(cache.misses, 2);

        // Removing the file and pruning clears cache
        fs::remove_file(&file).unwrap();
        cache.prune_missing();
        assert!(cache.claude_transcripts.is_empty());
    }

    #[test]
    fn opencode_cache_invalidates_when_wal_changes() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();
        let share_dir = paths.opencode_local.join("share").join("opencode");
        fs::create_dir_all(&share_dir).unwrap();
        let db_path = share_dir.join("opencode.db");

        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE session (
                id TEXT PRIMARY KEY,
                title TEXT,
                directory TEXT,
                time_created INTEGER,
                time_updated INTEGER
             );
             INSERT INTO session VALUES ('s1', 'Title 1', '/workspace/app', 1765500000000, 1765500001000);",
        )
        .unwrap();

        let mut cache = SessionCache::new();
        let r1 =
            scan_all_sessions_cached(&store, None, Some(SessionTool::OpenCode), &[], &mut cache);
        assert_eq!(r1.len(), 1);
        assert_eq!(cache.misses, 1);

        // Unchanged DB + WAL -> cache hit
        let r2 =
            scan_all_sessions_cached(&store, None, Some(SessionTool::OpenCode), &[], &mut cache);
        assert_eq!(r2.len(), 1);
        assert_eq!(cache.hits, 1);

        // New write goes to WAL -> DbFingerprint changes -> cache miss & sees new row
        conn.execute(
            "INSERT INTO session VALUES ('s2', 'Title 2', '/workspace/app', 1765500002000, 1765500003000)",
            [],
        )
        .unwrap();

        let r3 =
            scan_all_sessions_cached(&store, None, Some(SessionTool::OpenCode), &[], &mut cache);
        assert_eq!(r3.len(), 2);
        assert_eq!(cache.misses, 2);
    }
}
