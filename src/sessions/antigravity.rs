use crate::config::ProfileStore;
use crate::sessions::cache::{FileFingerprint, SessionCache};
use crate::sessions::{
    collapse_whitespace, extract_workspace_name, file_mtime_utc, push_turn, truncate_chars,
    AiSession, SessionState, SessionTool, SessionTurn, StateSource, TokenUsage,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

pub fn scan_profile(
    store: &ProfileStore,
    profile: &str,
    known_workspaces: &HashMap<String, PathBuf>,
    cache: &mut SessionCache,
) -> Vec<AiSession> {
    let mut sessions = Vec::new();
    let paths = store.profile_paths(profile);
    let agy_root = &paths.antigravity_config;
    if !agy_root.is_dir() {
        return sessions;
    }

    let mut seen_ids: HashSet<String> = HashSet::new();

    for subdir in ["antigravity-cli", "antigravity"] {
        let base = agy_root.join(subdir);
        if !base.is_dir() {
            continue;
        }

        let conv_workspace_map = load_last_conversations_map(&base);
        let conv_meta_map = load_conversation_metadata_map(&base);
        let brain_dir = base.join("brain");
        if !brain_dir.is_dir() {
            continue;
        }

        let Ok(entries) = fs::read_dir(&brain_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let conv_dir = entry.path();
            if !conv_dir.is_dir() {
                continue;
            }
            let Some(conv_id) = entry.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if conv_id.is_empty() || !seen_ids.insert(conv_id.clone()) {
                continue;
            }

            let transcript_path = conv_dir
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl");
            if !transcript_path.is_file() {
                continue;
            }

            let meta = conv_meta_map.get(&conv_id);
            let mapped_cwd = conv_workspace_map
                .get(&conv_id)
                .cloned()
                .or_else(|| meta.and_then(|m| m.workspace_path.clone()));
            let Some(fp) = FileFingerprint::from_path(&transcript_path) else {
                continue;
            };
            if let Some((cached_fp, cached)) = cache.antigravity_transcripts.get(&transcript_path) {
                if *cached_fp == fp {
                    let mut s = cached.clone();
                    apply_conversation_meta(&mut s, meta, mapped_cwd.as_deref(), known_workspaces);
                    cache.record_hit();
                    sessions.push(s);
                    continue;
                }
            }

            cache.record_miss();
            let Ok(mut session) = parse_transcript_file(
                &transcript_path,
                &conv_id,
                mapped_cwd.clone(),
                profile,
                known_workspaces,
            ) else {
                continue;
            };
            apply_conversation_meta(&mut session, meta, mapped_cwd.as_deref(), known_workspaces);
            if session.updated_at.is_none() {
                session.updated_at = file_mtime_utc(&transcript_path);
            }
            cache
                .antigravity_transcripts
                .insert(transcript_path, (fp, session.clone()));
            sessions.push(session);
        }
    }

    sessions
}

/// Parses `cache/last_conversations.json` which maps workspace paths to conversation IDs
/// (handles both `{ "<workspace>": "<conv_id>" }` and `{ "<workspace>": { "conversationId": "..." } }`).
fn load_last_conversations_map(base: &Path) -> HashMap<String, String> {
    let mut conv_to_cwd = HashMap::new();
    let cache_path = base.join("cache").join("last_conversations.json");
    let Ok(content) = fs::read_to_string(&cache_path) else {
        return conv_to_cwd;
    };
    let Ok(val) = serde_json::from_str::<Value>(&content) else {
        return conv_to_cwd;
    };
    let Some(obj) = val.as_object() else {
        return conv_to_cwd;
    };

    for (ws_key, v) in obj {
        let conv_id = match v {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            Value::Object(m) => m
                .get("conversationId")
                .or_else(|| m.get("conversation_id"))
                .or_else(|| m.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            _ => None,
        };
        if let Some(cid) = conv_id {
            conv_to_cwd.insert(cid, ws_key.clone());
        }
    }
    conv_to_cwd
}

#[derive(Debug, Clone, Default)]
struct ConversationMeta {
    title: Option<String>,
    preview: Option<String>,
    workspace_path: Option<String>,
}

/// Parses `cache/conversation_metadata.json` (`conversations.<id>.summary.{Title, Preview, WorkspaceURIs}`).
fn load_conversation_metadata_map(base: &Path) -> HashMap<String, ConversationMeta> {
    let mut out = HashMap::new();
    let meta_path = base.join("cache").join("conversation_metadata.json");
    let Ok(content) = fs::read_to_string(&meta_path) else {
        return out;
    };
    let Ok(val) = serde_json::from_str::<Value>(&content) else {
        return out;
    };
    let Some(convs) = val
        .get("conversations")
        .and_then(Value::as_object)
        .or_else(|| val.as_object())
    else {
        return out;
    };

    for (cid, entry) in convs {
        let summary = entry.get("summary").unwrap_or(entry);
        let title = summary
            .get("Title")
            .or_else(|| summary.get("title"))
            .and_then(Value::as_str)
            .map(collapse_whitespace)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(&s, 120));
        let preview = summary
            .get("Preview")
            .or_else(|| summary.get("preview"))
            .and_then(Value::as_str)
            .map(extract_user_request)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(&s, 140));
        let workspace_path = summary
            .get("WorkspaceURIs")
            .or_else(|| summary.get("workspaceURIs"))
            .or_else(|| summary.get("workspace_uris"))
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .find_map(parse_workspace_uri)
            });

        if title.is_some() || preview.is_some() || workspace_path.is_some() {
            out.insert(
                cid.clone(),
                ConversationMeta {
                    title,
                    preview,
                    workspace_path,
                },
            );
        }
    }
    out
}

fn parse_workspace_uri(uri: &str) -> Option<String> {
    let trimmed = uri.trim();
    if let Some(rest) = trimmed.strip_prefix("file://") {
        let decoded = rest.replace("%20", " ");
        if !decoded.is_empty() {
            return Some(decoded);
        }
    } else if trimmed.starts_with('/') {
        return Some(trimmed.to_string());
    }
    None
}

fn apply_conversation_meta(
    session: &mut AiSession,
    meta: Option<&ConversationMeta>,
    mapped_cwd: Option<&str>,
    known_workspaces: &HashMap<String, PathBuf>,
) {
    if let Some(m) = meta {
        if let Some(title) = &m.title {
            session.custom_title = Some(title.clone());
        }
        if session.first_prompt.is_none() {
            if let Some(preview) = &m.preview {
                session.first_prompt = Some(preview.clone());
            }
        }
        if session.last_prompt.is_none() {
            if let Some(preview) = &m.preview {
                session.last_prompt = Some(preview.clone());
            }
        }
    }
    if session.container_cwd.is_none() {
        if let Some(cwd) = mapped_cwd {
            session.container_cwd = Some(cwd.to_string());
            session.workspace_name = extract_workspace_name(Some(cwd), "");
        }
    }
    if session.host_workspace.is_none() {
        session.host_workspace = known_workspaces.get(&session.workspace_name).cloned();
    }
}

/// Extracts the clean user prompt from Antigravity `USER_INPUT.content`, which wraps prompts in
/// `<USER_REQUEST>...</USER_REQUEST>` followed by `<ADDITIONAL_METADATA>` / settings XML blocks.
fn extract_user_request(raw: &str) -> String {
    if let Some(start_idx) = raw.find("<USER_REQUEST>") {
        let after_start = &raw[start_idx + "<USER_REQUEST>".len()..];
        let inner = match after_start.find("</USER_REQUEST>") {
            Some(end_idx) => &after_start[..end_idx],
            None => after_start,
        };
        return collapse_whitespace(inner);
    }

    let mut cleaned = raw.to_string();
    for tag in [
        "ADDITIONAL_METADATA",
        "USER_SETTINGS_CHANGE",
        "SYSTEM_MESSAGE",
        "EPHEMERAL_MESSAGE",
    ] {
        cleaned = strip_xml_block(&cleaned, tag);
    }
    collapse_whitespace(&cleaned)
}

fn strip_xml_block(text: &str, tag: &str) -> String {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = text.to_string();
    while let Some(start) = out.find(&open) {
        let rest_start = start + open.len();
        if let Some(rel_end) = out[rest_start..].find(&close) {
            let end = rest_start + rel_end + close.len();
            out.replace_range(start..end, " ");
        } else {
            out.truncate(start);
            break;
        }
    }
    out
}

pub fn parse_transcript_file(
    path: &Path,
    conv_id: &str,
    mapped_cwd: Option<String>,
    profile: &str,
    known_workspaces: &HashMap<String, PathBuf>,
) -> Result<AiSession> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);

    let mut cwd = mapped_cwd;
    let mut first_prompt: Option<String> = None;
    let mut last_prompt: Option<String> = None;
    let mut message_count: usize = 0;
    let mut started_at: Option<DateTime<Utc>> = None;
    let mut updated_at: Option<DateTime<Utc>> = None;
    let mut turns: Vec<SessionTurn> = Vec::new();
    let mut tokens = TokenUsage::default();
    let mut last_state = SessionState::Idle;

    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let ts = val
            .get("created_at")
            .or_else(|| val.get("timestamp"))
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));

        if let Some(t) = ts {
            if started_at.is_none() {
                started_at = Some(t);
            }
            updated_at = Some(updated_at.map(|prev| prev.max(t)).unwrap_or(t));
        }

        let step_type = val.get("type").and_then(Value::as_str).unwrap_or("");
        let status = val.get("status").and_then(Value::as_str).unwrap_or("");

        match step_type {
            "USER_INPUT" => {
                if let Some(content) = val.get("content").and_then(Value::as_str) {
                    let clean = extract_user_request(content);
                    if !clean.is_empty() {
                        message_count += 1;
                        if first_prompt.is_none() {
                            first_prompt = Some(truncate_chars(&clean, 140));
                        }
                        last_prompt = Some(truncate_chars(&clean, 140));
                        push_turn(&mut turns, "user", ts, truncate_chars(&clean, 240));
                        last_state = SessionState::Thinking;
                    }
                }
            }
            "PLANNER_RESPONSE" => {
                let mut had_tools = false;
                let mut last_tool_name: Option<String> = None;

                tokens.input_tokens += val.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                tokens.cache_read_tokens += val
                    .get("cache_read_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                tokens.output_tokens += val
                    .get("output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);

                if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        let name = call
                            .get("name")
                            .or_else(|| call.get("tool_name"))
                            .and_then(Value::as_str)
                            .unwrap_or("tool");
                        had_tools = true;
                        last_tool_name = Some(name.to_string());
                        push_turn(&mut turns, "tool", ts, format!("Called tool: {name}"));

                        // Infer /workspace/<name> from tool call arguments if cwd not yet known
                        if cwd.is_none() {
                            if let Some(inferred) = infer_workspace_from_json(call) {
                                cwd = Some(inferred);
                            }
                        }
                    }
                }

                if let Some(content) = val.get("content").and_then(Value::as_str) {
                    let clean = collapse_whitespace(content);
                    if !clean.is_empty() {
                        message_count += 1;
                        push_turn(&mut turns, "assistant", ts, truncate_chars(&clean, 240));
                    }
                }

                if had_tools && status != "DONE" {
                    last_state = SessionState::RunningTool {
                        tool: last_tool_name.unwrap_or_else(|| "tool".to_string()),
                    };
                } else if had_tools {
                    last_state = SessionState::Thinking;
                } else {
                    last_state = SessionState::WaitingForInput;
                }
            }
            _ => {
                if cwd.is_none() {
                    if let Some(c) = val.get("cwd").and_then(Value::as_str) {
                        if !c.is_empty() {
                            cwd = Some(c.to_string());
                        }
                    }
                }
            }
        }
    }

    let workspace_name = extract_workspace_name(cwd.as_deref(), "");
    let host_workspace = known_workspaces.get(&workspace_name).cloned();

    Ok(AiSession {
        tool: SessionTool::Antigravity,
        session_id: conv_id.to_string(),
        custom_title: None,
        slug: None,
        profile: profile.to_string(),
        project_dir_encoded: String::new(),
        container_cwd: cwd,
        workspace_name,
        host_workspace,
        host_workspace_exists: false,
        git_branch: None,
        summary: None,
        first_prompt,
        last_prompt,
        message_count,
        tokens,
        started_at,
        updated_at,
        state: last_state,
        state_source: StateSource::Transcript,
        live_container: None,
        recent_turns: turns,
        transcript_path: Some(path.to_path_buf()),
    })
}

fn infer_workspace_from_json(val: &Value) -> Option<String> {
    let serialized = val.to_string();
    let idx = serialized.find("/workspace/")?;
    let after = &serialized[idx + "/workspace/".len()..];
    let name: String = after
        .chars()
        .take_while(|&c| c != '/' && c != '"' && c != '\\' && !c.is_whitespace())
        .collect();
    if name.is_empty() {
        None
    } else {
        Some(format!("/workspace/{name}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::scan_all_sessions;
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn parses_antigravity_transcript_and_last_conversations_map() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("work").unwrap();

        let agy_base = paths.antigravity_config.join("antigravity-cli");
        let cache_dir = agy_base.join("cache");
        let logs_dir = agy_base
            .join("brain")
            .join("conv-uuid-999")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&cache_dir).unwrap();
        fs::create_dir_all(&logs_dir).unwrap();

        let cache = json!({
            "/workspace/IdeaProjects-ml-lab": "conv-uuid-999"
        });
        fs::write(
            cache_dir.join("last_conversations.json"),
            serde_json::to_string(&cache).unwrap(),
        )
        .unwrap();

        let lines = [
            json!({
                "step_index": 1,
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-12T08:10:00Z",
                "content": "Inspect training pipeline metrics"
            })
            .to_string(),
            json!({
                "step_index": 2,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-12T08:10:08Z",
                "content": "Checked all metrics and plots.",
                "tool_calls": [{ "name": "read_file", "arguments": { "Path": "/workspace/IdeaProjects-ml-lab/train.py" } }]
            })
            .to_string(),
        ];
        fs::write(logs_dir.join("transcript.jsonl"), lines.join("\n")).unwrap();

        let sessions = scan_all_sessions(&store, Some("work"), Some(SessionTool::Antigravity), &[]);
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(s.tool, SessionTool::Antigravity);
        assert_eq!(s.session_id, "conv-uuid-999");
        assert_eq!(s.workspace_name, "IdeaProjects-ml-lab");
        assert_eq!(
            s.first_prompt.as_deref(),
            Some("Inspect training pipeline metrics")
        );
        assert_eq!(s.recent_turns.len(), 3);
    }

    #[test]
    fn strips_user_request_xml_loads_metadata_and_accumulates_tokens() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();

        let agy_base = paths.antigravity_config.join("antigravity-cli");
        let cache_dir = agy_base.join("cache");
        let logs_dir = agy_base
            .join("brain")
            .join("conv-xml-123")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&cache_dir).unwrap();
        fs::create_dir_all(&logs_dir).unwrap();

        // Notice last_conversations.json is absent; WorkspaceURIs should still resolve cwd.
        let meta = json!({
            "conversations": {
                "conv-xml-123": {
                    "summary": {
                        "ID": "conv-xml-123",
                        "Title": "Casual Greeting",
                        "Preview": "hi there",
                        "WorkspaceURIs": ["file:///workspace/tmp-experiments_random_ai"]
                    }
                }
            }
        });
        fs::write(
            cache_dir.join("conversation_metadata.json"),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();

        let lines = [
            json!({
                "step_index": 0,
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-12-17T06:46:19Z",
                "content": "<USER_REQUEST>\nhi there\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-12-17T07:46:19+01:00.\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nskip\n</USER_SETTINGS_CHANGE>"
            })
            .to_string(),
            json!({
                "step_index": 1,
                "type": "PLANNER_RESPONSE",
                "status": "DONE",
                "created_at": "2026-12-17T06:46:26Z",
                "content": "Hi there! How can I help?",
                "input_tokens": 1200,
                "cache_read_tokens": 800,
                "output_tokens": 45
            })
            .to_string(),
        ];
        fs::write(logs_dir.join("transcript.jsonl"), lines.join("\n")).unwrap();

        let sessions =
            scan_all_sessions(&store, Some("default"), Some(SessionTool::Antigravity), &[]);
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(s.custom_title.as_deref(), Some("Casual Greeting"));
        assert_eq!(s.first_prompt.as_deref(), Some("hi there"));
        assert_eq!(s.display_session_name(), "Casual Greeting");
        assert_eq!(s.workspace_name, "tmp-experiments_random_ai");
        assert_eq!(s.tokens.input_tokens, 1200);
        assert_eq!(s.tokens.cache_read_tokens, 800);
        assert_eq!(s.tokens.output_tokens, 45);
        assert_eq!(s.recent_turns[0].text, "hi there");
    }
}
