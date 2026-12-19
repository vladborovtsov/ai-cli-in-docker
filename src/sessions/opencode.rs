use crate::config::ProfileStore;
use crate::sessions::cache::{DbFingerprint, FileFingerprint, SessionCache};
use crate::sessions::{
    collapse_whitespace, extract_workspace_name, file_mtime_utc, push_turn, truncate_chars,
    AiSession, SessionState, SessionTool, SessionTurn, StateSource, TokenUsage,
};
use chrono::{DateTime, TimeZone, Utc};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub fn scan_profile(
    store: &ProfileStore,
    profile: &str,
    known_workspaces: &HashMap<String, PathBuf>,
    cache: &mut SessionCache,
) -> Vec<AiSession> {
    let paths = store.profile_paths(profile);
    let share_dir = paths.opencode_local.join("share").join("opencode");
    if !share_dir.is_dir() {
        return Vec::new();
    }

    let db_path = share_dir.join("opencode.db");
    if db_path.is_file() {
        if let Some(fp) = DbFingerprint::from_db_path(&db_path) {
            if let Some((cached_fp, cached)) = cache.opencode_dbs.get(&db_path) {
                if *cached_fp == fp {
                    let mut list = cached.clone();
                    for s in &mut list {
                        if s.host_workspace.is_none() {
                            s.host_workspace = known_workspaces.get(&s.workspace_name).cloned();
                        }
                    }
                    cache.record_hit();
                    return list;
                }
            }
            cache.record_miss();
            if let Some(sessions) = scan_sqlite_db(&db_path, profile, known_workspaces) {
                cache.opencode_dbs.insert(db_path, (fp, sessions.clone()));
                return sessions;
            }
        }
    }

    // Fallback for older OpenCode versions that used loose JSON files under storage/session/
    let legacy_dir = share_dir.join("storage").join("session");
    if legacy_dir.is_dir() {
        return scan_legacy_json(&legacy_dir, profile, known_workspaces, cache);
    }

    Vec::new()
}

fn scan_sqlite_db(
    db_path: &Path,
    profile: &str,
    known_workspaces: &HashMap<String, PathBuf>,
) -> Option<Vec<AiSession>> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(200));

    let tables = list_tables(&conn);
    let session_table = if tables.contains("session") {
        "session"
    } else if tables.contains("session_v2") {
        "session_v2"
    } else {
        return Some(Vec::new());
    };

    let cols = list_columns(&conn, session_table);
    if !cols.contains("id") {
        return Some(Vec::new());
    }

    let sel_title = if cols.contains("title") {
        "title"
    } else {
        "NULL"
    };
    let sel_slug = if cols.contains("slug") {
        "slug"
    } else {
        "NULL"
    };
    let sel_dir = if cols.contains("directory") {
        "directory"
    } else {
        "NULL"
    };
    let sel_created = if cols.contains("time_created") {
        "time_created"
    } else {
        "NULL"
    };
    let sel_updated = if cols.contains("time_updated") {
        "time_updated"
    } else {
        "NULL"
    };
    let where_clause = if cols.contains("time_archived") {
        "WHERE time_archived IS NULL"
    } else {
        ""
    };
    let order_clause = if cols.contains("time_updated") {
        "ORDER BY time_updated DESC"
    } else {
        ""
    };

    let sql = format!(
        "SELECT id, {sel_title}, {sel_slug}, {sel_dir}, {sel_created}, {sel_updated} \
         FROM {session_table} {where_clause} {order_clause} LIMIT 200"
    );

    let mut stmt = conn.prepare(&sql).ok()?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1).unwrap_or(None),
                row.get::<_, Option<String>>(2).unwrap_or(None),
                row.get::<_, Option<String>>(3).unwrap_or(None),
                row.get::<_, Option<i64>>(4).unwrap_or(None),
                row.get::<_, Option<i64>>(5).unwrap_or(None),
            ))
        })
        .ok()?;

    let has_message_table = tables.contains("message");
    let has_part_table = tables.contains("part");

    let mut sessions = Vec::new();
    for row in rows.flatten() {
        let (id, title_raw, slug_raw, directory, created_ms, updated_ms) = row;
        if id.is_empty() {
            continue;
        }

        let custom_title = title_raw
            .map(|s| collapse_whitespace(&s))
            .filter(|s| !s.is_empty());
        let slug = slug_raw
            .map(|s| collapse_whitespace(&s))
            .filter(|s| !s.is_empty());

        let workspace_name = extract_workspace_name(directory.as_deref(), "");
        let host_workspace = known_workspaces.get(&workspace_name).cloned();
        let started_at = created_ms.and_then(millis_or_secs_to_utc);
        let updated_at = updated_ms
            .and_then(millis_or_secs_to_utc)
            .or(started_at)
            .or_else(|| file_mtime_utc(db_path));

        let msg_info = if has_message_table {
            load_sqlite_messages(&conn, &id, has_part_table)
        } else {
            SqliteMessageInfo::default()
        };

        sessions.push(AiSession {
            tool: SessionTool::OpenCode,
            session_id: id,
            custom_title: custom_title.clone(),
            slug,
            profile: profile.to_string(),
            project_dir_encoded: String::new(),
            container_cwd: directory,
            workspace_name,
            host_workspace,
            host_workspace_exists: false,
            git_branch: None,
            summary: custom_title,
            first_prompt: msg_info.first_prompt,
            last_prompt: msg_info.last_prompt,
            message_count: msg_info.message_count,
            tokens: msg_info.tokens,
            started_at,
            updated_at,
            state: msg_info.inferred_state,
            state_source: StateSource::Database,
            live_container: None,
            recent_turns: msg_info.recent_turns,
            transcript_path: Some(db_path.to_path_buf()),
        });
    }

    Some(sessions)
}

#[derive(Default)]
struct SqliteMessageInfo {
    first_prompt: Option<String>,
    last_prompt: Option<String>,
    message_count: usize,
    tokens: TokenUsage,
    recent_turns: Vec<SessionTurn>,
    inferred_state: SessionState,
}

fn load_sqlite_messages(
    conn: &Connection,
    session_id: &str,
    has_part_table: bool,
) -> SqliteMessageInfo {
    let mut info = SqliteMessageInfo::default();
    let msg_cols = list_columns(conn, "message");
    if !msg_cols.contains("id") || !msg_cols.contains("session_id") {
        return info;
    }

    let sel_data = if msg_cols.contains("data") {
        "data"
    } else {
        "NULL"
    };
    let sel_time = if msg_cols.contains("time_created") {
        "time_created"
    } else {
        "NULL"
    };
    let order = if msg_cols.contains("time_created") {
        "ORDER BY time_created ASC"
    } else {
        "ORDER BY rowid ASC"
    };

    let sql =
        format!("SELECT id, {sel_data}, {sel_time} FROM message WHERE session_id = ?1 {order}");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return info;
    };
    let Ok(rows) = stmt.query_map([session_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1).unwrap_or(None),
            row.get::<_, Option<i64>>(2).unwrap_or(None),
        ))
    }) else {
        return info;
    };

    // Load parts grouped by message_id if part table exists
    let mut parts_by_msg: HashMap<String, Vec<Value>> = HashMap::new();
    if has_part_table {
        let part_cols = list_columns(conn, "part");
        if part_cols.contains("message_id") && part_cols.contains("data") {
            let p_order = if part_cols.contains("time_created") {
                "ORDER BY time_created ASC"
            } else {
                "ORDER BY rowid ASC"
            };
            let p_sql = if part_cols.contains("session_id") {
                format!("SELECT message_id, data FROM part WHERE session_id = ?1 {p_order}")
            } else {
                format!(
                    "SELECT p.message_id, p.data FROM part p \
                     JOIN message m ON p.message_id = m.id \
                     WHERE m.session_id = ?1 {p_order}"
                )
            };
            if let Ok(mut p_stmt) = conn.prepare(&p_sql) {
                if let Ok(p_rows) = p_stmt.query_map([session_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1).unwrap_or(None),
                    ))
                }) {
                    for (mid, data_opt) in p_rows.flatten() {
                        if let Some(raw) = data_opt {
                            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                                parts_by_msg.entry(mid).or_default().push(val);
                            }
                        }
                    }
                }
            }
        }
    }

    let mut last_role: Option<String> = None;
    let mut active_tool: Option<String> = None;

    for (mid, data_opt, time_ms) in rows.flatten() {
        info.message_count += 1;
        let ts = time_ms.and_then(millis_or_secs_to_utc);
        let data_val: Value = data_opt
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(Value::Null);

        let role = data_val
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("assistant")
            .to_string();

        // Accumulate token usage if embedded in message data JSON
        if let Some(tok) = data_val.get("tokens") {
            info.tokens.input_tokens += tok.get("input").and_then(Value::as_u64).unwrap_or(0);
            info.tokens.output_tokens += tok.get("output").and_then(Value::as_u64).unwrap_or(0);
            if let Some(cache) = tok.get("cache") {
                info.tokens.cache_read_tokens +=
                    cache.get("read").and_then(Value::as_u64).unwrap_or(0);
                info.tokens.cache_creation_tokens +=
                    cache.get("write").and_then(Value::as_u64).unwrap_or(0);
            }
        }

        let mut text_parts = Vec::new();
        if let Some(parts) = parts_by_msg.get(&mid) {
            for p in parts {
                let ptype = p.get("type").and_then(Value::as_str).unwrap_or("");
                if ptype == "text" {
                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                        if !t.trim().is_empty() {
                            text_parts.push(t.to_string());
                        }
                    }
                } else if ptype == "tool" || ptype == "tool-invocation" {
                    let tname = p
                        .get("tool")
                        .or_else(|| p.get("toolName"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let status = p
                        .pointer("/state/status")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    if status == "running" || status == "pending" {
                        active_tool = Some(tname.clone());
                    } else if active_tool.as_deref() == Some(tname.as_str()) {
                        active_tool = None;
                    }
                    push_turn(
                        &mut info.recent_turns,
                        "tool",
                        ts,
                        format!("Called tool: {tname}"),
                    );
                }
            }
        }

        if !text_parts.is_empty() {
            let clean = collapse_whitespace(&text_parts.join(" "));
            if !clean.is_empty() {
                if role == "user" {
                    if info.first_prompt.is_none() {
                        info.first_prompt = Some(truncate_chars(&clean, 140));
                    }
                    info.last_prompt = Some(truncate_chars(&clean, 140));
                    push_turn(
                        &mut info.recent_turns,
                        "user",
                        ts,
                        truncate_chars(&clean, 240),
                    );
                } else {
                    push_turn(
                        &mut info.recent_turns,
                        "assistant",
                        ts,
                        truncate_chars(&clean, 240),
                    );
                }
            }
        }

        last_role = Some(role);
    }

    info.inferred_state = if let Some(t) = active_tool {
        SessionState::RunningTool { tool: t }
    } else {
        match last_role.as_deref() {
            Some("user") => SessionState::Thinking,
            Some("assistant") => SessionState::WaitingForInput,
            _ => SessionState::Idle,
        }
    };

    info
}

fn scan_legacy_json(
    dir: &Path,
    profile: &str,
    known_workspaces: &HashMap<String, PathBuf>,
    cache: &mut SessionCache,
) -> Vec<AiSession> {
    let mut files = Vec::new();
    collect_json_files(dir, &mut files, 0);
    let mut sessions = Vec::new();

    for path in files {
        let Some(fp) = FileFingerprint::from_path(&path) else {
            continue;
        };
        if let Some((cached_fp, cached)) = cache.opencode_legacy.get(&path) {
            if *cached_fp == fp {
                let mut s = cached.clone();
                if s.host_workspace.is_none() {
                    s.host_workspace = known_workspaces.get(&s.workspace_name).cloned();
                }
                cache.record_hit();
                sessions.push(s);
                continue;
            }
        }
        cache.record_miss();
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&content) else {
            continue;
        };
        let Some(id) = val.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        let title = val
            .get("title")
            .and_then(Value::as_str)
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty());
        let slug = val
            .get("slug")
            .and_then(Value::as_str)
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty());
        let directory = val
            .get("directory")
            .and_then(Value::as_str)
            .map(str::to_string);
        let created = val
            .pointer("/time/created")
            .and_then(Value::as_i64)
            .and_then(millis_or_secs_to_utc);
        let updated = val
            .pointer("/time/updated")
            .and_then(Value::as_i64)
            .and_then(millis_or_secs_to_utc)
            .or(created)
            .or_else(|| file_mtime_utc(&path));

        let workspace_name = extract_workspace_name(directory.as_deref(), "");
        let host_workspace = known_workspaces.get(&workspace_name).cloned();

        let sess = AiSession {
            tool: SessionTool::OpenCode,
            session_id: id.to_string(),
            custom_title: title.clone(),
            slug,
            profile: profile.to_string(),
            project_dir_encoded: String::new(),
            container_cwd: directory,
            workspace_name,
            host_workspace,
            host_workspace_exists: false,
            git_branch: None,
            summary: title,
            first_prompt: None,
            last_prompt: None,
            message_count: 0,
            tokens: TokenUsage::default(),
            started_at: created,
            updated_at: updated,
            state: SessionState::Idle,
            state_source: StateSource::Transcript,
            live_container: None,
            recent_turns: Vec::new(),
            transcript_path: Some(path.clone()),
        };
        cache.opencode_legacy.insert(path, (fp, sess.clone()));
        sessions.push(sess);
    }

    sessions
}

fn collect_json_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(&path, out, depth + 1);
        } else if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("json") {
            out.push(path);
        }
    }
}

fn list_tables(conn: &Connection) -> HashSet<String> {
    let mut set = HashSet::new();
    if let Ok(mut stmt) = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for name in rows.flatten() {
                set.insert(name);
            }
        }
    }
    set
}

fn list_columns(conn: &Connection, table: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    let sql = format!("PRAGMA table_info({table})");
    if let Ok(mut stmt) = conn.prepare(&sql) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) {
            for name in rows.flatten() {
                set.insert(name);
            }
        }
    }
    set
}

fn millis_or_secs_to_utc(raw: i64) -> Option<DateTime<Utc>> {
    if raw <= 0 {
        return None;
    }
    if raw > 10_000_000_000 {
        Utc.timestamp_millis_opt(raw).single()
    } else {
        Utc.timestamp_opt(raw, 0).single()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::scan_all_sessions;
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn reads_opencode_sqlite_db_sessions_messages_and_tokens() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();

        let share_dir = paths.opencode_local.join("share").join("opencode");
        fs::create_dir_all(&share_dir).unwrap();
        let db_path = share_dir.join("opencode.db");

        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE session (
                id TEXT PRIMARY KEY,
                title TEXT,
                slug TEXT,
                directory TEXT,
                time_created INTEGER,
                time_updated INTEGER,
                time_archived INTEGER
            );
            CREATE TABLE message (
                id TEXT PRIMARY KEY,
                session_id TEXT,
                data TEXT,
                time_created INTEGER
            );
            CREATE TABLE part (
                id TEXT PRIMARY KEY,
                message_id TEXT,
                session_id TEXT,
                data TEXT,
                time_created INTEGER
            );",
        )
        .unwrap();

        conn.execute(
            "INSERT INTO session VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
            rusqlite::params![
                "ses_abc123",
                "Build dashboard charts",
                "sunny-pine",
                "/workspace/IdeaProjects-webapp",
                1765500000000i64,
                1765500600000i64
            ],
        )
        .unwrap();

        let msg1 = json!({ "role": "user" }).to_string();
        let msg2 = json!({
            "role": "assistant",
            "tokens": { "input": 800, "output": 150, "cache": { "read": 200, "write": 50 } }
        })
        .to_string();
        conn.execute(
            "INSERT INTO message VALUES ('m1', 'ses_abc123', ?1, 1765500001000)",
            [msg1],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message VALUES ('m2', 'ses_abc123', ?1, 1765500005000)",
            [msg2],
        )
        .unwrap();

        let part1 = json!({ "type": "text", "text": "Add revenue chart" }).to_string();
        let part2 = json!({ "type": "text", "text": "Done adding chart." }).to_string();
        conn.execute(
            "INSERT INTO part VALUES ('p1', 'm1', 'ses_abc123', ?1, 1765500001000)",
            [part1],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO part VALUES ('p2', 'm2', 'ses_abc123', ?1, 1765500005000)",
            [part2],
        )
        .unwrap();
        drop(conn);

        let sessions = scan_all_sessions(&store, None, Some(SessionTool::OpenCode), &[]);
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(s.tool, SessionTool::OpenCode);
        assert_eq!(s.session_id, "ses_abc123");
        assert_eq!(s.display_session_name(), "Build dashboard charts");
        assert_eq!(s.workspace_name, "IdeaProjects-webapp");
        assert_eq!(s.first_prompt.as_deref(), Some("Add revenue chart"));
        assert_eq!(s.tokens.input_tokens, 800);
        assert_eq!(s.tokens.output_tokens, 150);
        assert_eq!(s.tokens.cache_read_tokens, 200);
        assert_eq!(s.state_source, StateSource::Database);
    }

    #[test]
    fn falls_back_to_legacy_opencode_json_files() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();

        let legacy_dir = paths
            .opencode_local
            .join("share")
            .join("opencode")
            .join("storage")
            .join("session")
            .join("proj1");
        fs::create_dir_all(&legacy_dir).unwrap();

        let sess_json = json!({
            "id": "ses_legacy_1",
            "title": "Legacy refactor",
            "directory": "/workspace/old-repo",
            "time": { "created": 1765500000000i64, "updated": 1765500100000i64 }
        });
        fs::write(
            legacy_dir.join("ses_legacy_1.json"),
            serde_json::to_string(&sess_json).unwrap(),
        )
        .unwrap();

        let sessions = scan_all_sessions(&store, None, Some(SessionTool::OpenCode), &[]);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "ses_legacy_1");
        assert_eq!(sessions[0].display_session_name(), "Legacy refactor");
        assert_eq!(sessions[0].workspace_name, "old-repo");
    }
}
