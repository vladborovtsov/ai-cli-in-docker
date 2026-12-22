use crate::config::ProfileStore;
use crate::sessions::cache::{FileFingerprint, SessionCache};
use crate::sessions::{
    collapse_whitespace, extract_workspace_name, file_mtime_utc, push_turn, truncate_chars,
    AiSession, SessionState, SessionTool, SessionTurn, StateSource, TokenUsage,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::collections::HashMap;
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
    let sessions_root = paths.codex_config.join("sessions");
    if !sessions_root.is_dir() {
        return sessions;
    }

    let mut jsonl_files = Vec::new();
    collect_jsonl_files(&sessions_root, &mut jsonl_files, 0);

    for path in jsonl_files {
        let Some(fp) = FileFingerprint::from_path(&path) else {
            continue;
        };
        if let Some((cached_fp, cached)) = cache.codex_rollouts.get(&path) {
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
        let Ok(mut session) = parse_rollout_file(&path, profile, known_workspaces) else {
            continue;
        };
        if session.updated_at.is_none() {
            session.updated_at = file_mtime_utc(&path);
        }
        cache.codex_rollouts.insert(path, (fp, session.clone()));
        sessions.push(session);
    }

    sessions
}

fn collect_jsonl_files(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 5 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_jsonl_files(&path, out, depth + 1);
        } else if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            out.push(path);
        }
    }
}

pub fn parse_rollout_file(
    path: &Path,
    profile: &str,
    known_workspaces: &HashMap<String, PathBuf>,
) -> Result<AiSession> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);

    let fallback_id = extract_id_from_filename(path);
    let mut session_id = fallback_id;
    let mut cwd: Option<String> = None;
    let mut git_branch: Option<String> = None;
    let mut first_prompt: Option<String> = None;
    let mut last_prompt: Option<String> = None;
    let mut message_count: usize = 0;
    let mut tokens = TokenUsage::default();
    let mut started_at: Option<DateTime<Utc>> = None;
    let mut updated_at: Option<DateTime<Utc>> = None;
    let mut pending_calls: Vec<(String, String)> = Vec::new();
    let mut last_event: Option<CodexEvent> = None;
    let mut turns: Vec<SessionTurn> = Vec::new();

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
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));

        if let Some(t) = ts {
            if started_at.is_none() {
                started_at = Some(t);
            }
            updated_at = Some(updated_at.map(|prev| prev.max(t)).unwrap_or(t));
        }

        let entry_type = val.get("type").and_then(Value::as_str).unwrap_or("");
        let payload = val.get("payload").unwrap_or(&Value::Null);

        let mut state_ctx = ParseState {
            cwd: &mut cwd,
            first_prompt: &mut first_prompt,
            last_prompt: &mut last_prompt,
            message_count: &mut message_count,
            pending_calls: &mut pending_calls,
            last_event: &mut last_event,
            turns: &mut turns,
        };

        match entry_type {
            "" => {
                // Legacy (2025) Codex header line: {"id": "...", "timestamp": "...", "git": {...}}
                if let Some(id) = val.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        session_id = id.to_string();
                    }
                }
                if state_ctx.cwd.is_none() {
                    if let Some(c) = val.get("cwd").and_then(Value::as_str) {
                        if !c.is_empty() {
                            *state_ctx.cwd = Some(c.to_string());
                        }
                    }
                }
                if git_branch.is_none() {
                    if let Some(branch) = val
                        .pointer("/git/branch")
                        .and_then(Value::as_str)
                        .or_else(|| val.get("git_branch").and_then(Value::as_str))
                    {
                        if !branch.is_empty() {
                            git_branch = Some(branch.to_string());
                        }
                    }
                }
            }
            "session_meta" => {
                if let Some(id) = payload.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        session_id = id.to_string();
                    }
                }
                if let Some(c) = payload.get("cwd").and_then(Value::as_str) {
                    if !c.is_empty() {
                        *state_ctx.cwd = Some(c.to_string());
                    }
                }
                if let Some(branch) = payload
                    .pointer("/git/branch")
                    .and_then(Value::as_str)
                    .or_else(|| payload.get("git_branch").and_then(Value::as_str))
                {
                    if !branch.is_empty() {
                        git_branch = Some(branch.to_string());
                    }
                }
            }
            "turn_context" => {
                if state_ctx.cwd.is_none() {
                    if let Some(c) = payload.get("cwd").and_then(Value::as_str) {
                        if !c.is_empty() {
                            *state_ctx.cwd = Some(c.to_string());
                        }
                    }
                }
            }
            "event_msg" => {
                let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");
                match ptype {
                    "user_message" => {
                        if let Some(msg) = payload
                            .get("message")
                            .and_then(Value::as_str)
                            .or_else(|| payload.get("text").and_then(Value::as_str))
                        {
                            let clean = collapse_whitespace(msg);
                            if !clean.is_empty() {
                                *state_ctx.message_count += 1;
                                if state_ctx.first_prompt.is_none() {
                                    *state_ctx.first_prompt = Some(truncate_chars(&clean, 140));
                                }
                                *state_ctx.last_prompt = Some(truncate_chars(&clean, 140));
                                push_turn(state_ctx.turns, "user", ts, truncate_chars(&clean, 240));
                                *state_ctx.last_event = Some(CodexEvent::User);
                            }
                        }
                    }
                    "agent_message" => {
                        if let Some(msg) = payload
                            .get("message")
                            .and_then(Value::as_str)
                            .or_else(|| payload.get("text").and_then(Value::as_str))
                        {
                            let clean = collapse_whitespace(msg);
                            if !clean.is_empty() {
                                *state_ctx.message_count += 1;
                                push_turn(
                                    state_ctx.turns,
                                    "assistant",
                                    ts,
                                    truncate_chars(&clean, 240),
                                );
                                if state_ctx.pending_calls.is_empty() {
                                    *state_ctx.last_event = Some(CodexEvent::Assistant);
                                }
                            }
                        }
                    }
                    "token_count" => {
                        if let Some(usage) = payload
                            .pointer("/info/total_token_usage")
                            .or_else(|| payload.pointer("/info/last_token_usage"))
                        {
                            tokens.input_tokens = usage
                                .get("input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(tokens.input_tokens);
                            tokens.output_tokens = usage
                                .get("output_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(tokens.output_tokens);
                            tokens.cache_read_tokens = usage
                                .get("cached_input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(tokens.cache_read_tokens);
                        }
                    }
                    _ => {}
                }
            }
            "response_item" => {
                process_response_item(payload, ts, &mut state_ctx);
            }
            "message"
            | "function_call"
            | "custom_tool_call"
            | "function_call_output"
            | "custom_tool_call_output"
            | "local_shell_call" => {
                // Legacy (2025) unwrapped top-level Responses API records
                process_response_item(&val, ts, &mut state_ctx);
            }
            _ => {}
        }
    }

    let workspace_name = extract_workspace_name(cwd.as_deref(), "");
    let host_workspace = known_workspaces.get(&workspace_name).cloned();

    let state = if let Some((_, tool)) = pending_calls.last() {
        SessionState::RunningTool { tool: tool.clone() }
    } else {
        match last_event {
            Some(CodexEvent::User | CodexEvent::ToolOutput | CodexEvent::ToolCall) => {
                SessionState::Thinking
            }
            Some(CodexEvent::Assistant) => SessionState::WaitingForInput,
            None => SessionState::Idle,
        }
    };

    Ok(AiSession {
        tool: SessionTool::Codex,
        session_id,
        custom_title: None,
        slug: None,
        profile: profile.to_string(),
        project_dir_encoded: String::new(),
        container_cwd: cwd,
        workspace_name,
        host_workspace,
        host_workspace_exists: false,
        git_branch,
        summary: None,
        first_prompt,
        last_prompt,
        message_count,
        tokens,
        started_at,
        updated_at,
        state,
        state_source: StateSource::Transcript,
        live_container: None,
        recent_turns: turns,
        transcript_path: Some(path.to_path_buf()),
    })
}

struct ParseState<'a> {
    cwd: &'a mut Option<String>,
    first_prompt: &'a mut Option<String>,
    last_prompt: &'a mut Option<String>,
    message_count: &'a mut usize,
    pending_calls: &'a mut Vec<(String, String)>,
    last_event: &'a mut Option<CodexEvent>,
    turns: &'a mut Vec<SessionTurn>,
}

fn process_response_item(item: &Value, ts: Option<DateTime<Utc>>, state: &mut ParseState<'_>) {
    let ptype = item.get("type").and_then(Value::as_str).unwrap_or("");
    match ptype {
        "function_call" | "custom_tool_call" => {
            let call_id = item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("call")
                .to_string();
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            state.pending_calls.retain(|(id, _)| id != &call_id);
            state.pending_calls.push((call_id, name.clone()));
            push_turn(state.turns, "tool", ts, format!("Called tool: {name}"));
            *state.last_event = Some(CodexEvent::ToolCall);
        }
        "local_shell_call" => {
            let call_id = item
                .get("call_id")
                .and_then(Value::as_str)
                .unwrap_or("shell")
                .to_string();
            if state.cwd.is_none() {
                if let Some(wd) = item
                    .pointer("/action/working_directory")
                    .and_then(Value::as_str)
                {
                    if !wd.is_empty() {
                        *state.cwd = Some(wd.to_string());
                    }
                }
            }
            state.pending_calls.retain(|(id, _)| id != &call_id);
            state.pending_calls.push((call_id, "shell".to_string()));
            push_turn(state.turns, "tool", ts, "Called tool: shell".to_string());
            *state.last_event = Some(CodexEvent::ToolCall);
        }
        "function_call_output" | "custom_tool_call_output" => {
            if let Some(call_id) = item.get("call_id").and_then(Value::as_str) {
                state.pending_calls.retain(|(id, _)| id != call_id);
            }
            *state.last_event = Some(CodexEvent::ToolOutput);
        }
        "message" => {
            let role = item.get("role").and_then(Value::as_str).unwrap_or("");
            if let Some(text) = extract_response_message_text(item.get("content")) {
                // Extract <cwd> from <environment_context> before skipping system preambles
                if state.cwd.is_none() {
                    if let Some(extracted_cwd) = extract_cwd_from_env_context(&text) {
                        *state.cwd = Some(extracted_cwd);
                    }
                }
                let clean = collapse_whitespace(&text);
                if !clean.is_empty() && !is_codex_system_preamble(&clean) {
                    match role {
                        "user" => {
                            if state.first_prompt.is_none() {
                                *state.first_prompt = Some(truncate_chars(&clean, 140));
                            }
                            let dup = state
                                .turns
                                .last()
                                .map(|t| t.role == "user" && t.text == truncate_chars(&clean, 240))
                                .unwrap_or(false);
                            if !dup {
                                *state.message_count += 1;
                                *state.last_prompt = Some(truncate_chars(&clean, 140));
                                push_turn(state.turns, "user", ts, truncate_chars(&clean, 240));
                                *state.last_event = Some(CodexEvent::User);
                            }
                        }
                        "assistant" => {
                            let dup = state
                                .turns
                                .last()
                                .map(|t| {
                                    t.role == "assistant" && t.text == truncate_chars(&clean, 240)
                                })
                                .unwrap_or(false);
                            if !dup {
                                *state.message_count += 1;
                                push_turn(
                                    state.turns,
                                    "assistant",
                                    ts,
                                    truncate_chars(&clean, 240),
                                );
                                if state.pending_calls.is_empty() {
                                    *state.last_event = Some(CodexEvent::Assistant);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        _ => {}
    }
}

fn extract_cwd_from_env_context(text: &str) -> Option<String> {
    if let Some(start) = text.find("<cwd>") {
        let rest = &text[start + "<cwd>".len()..];
        if let Some(end) = rest.find("</cwd>") {
            let val = rest[..end].trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Current working directory:") {
            let val = rest.trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodexEvent {
    User,
    ToolCall,
    ToolOutput,
    Assistant,
}

fn extract_id_from_filename(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("codex-session");
    // rollout-2026-08-04T21-14-09-<uuid>
    if let Some(rest) = stem.strip_prefix("rollout-") {
        if rest.len() > 20 {
            if let Some(after_ts) = rest.get(20..) {
                if !after_ts.is_empty() {
                    return after_ts.to_string();
                }
            }
        }
    }
    stem.to_string()
}

fn extract_response_message_text(content: Option<&Value>) -> Option<String> {
    let content = content?;
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(arr) => {
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(|b| {
                    let btype = b.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(btype, "input_text" | "output_text" | "text") {
                        b.get("text").and_then(Value::as_str)
                    } else {
                        None
                    }
                })
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join(" "))
            }
        }
        _ => None,
    }
}

fn is_codex_system_preamble(text: &str) -> bool {
    text.starts_with("<environment_context>")
        || text.starts_with("<permissions instructions>")
        || text.starts_with("<user_instructions>")
        || text.starts_with("<INSTRUCTIONS>")
        || text.starts_with("# AGENTS.md")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::RunningContainer;
    use crate::sessions::scan_all_sessions;
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn parses_codex_rollout_jsonl_and_correlates_live_container() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();

        let rollout_dir = paths
            .codex_config
            .join("sessions")
            .join("2026")
            .join("12")
            .join("12");
        fs::create_dir_all(&rollout_dir).unwrap();

        let lines = [
            json!({
                "timestamp": "2026-12-12T08:00:00Z",
                "type": "session_meta",
                "payload": {
                    "id": "codex-uuid-123",
                    "cwd": "/workspace/IdeaProjects-api",
                    "git": { "branch": "feat/auth" }
                }
            })
            .to_string(),
            json!({
                "timestamp": "2026-12-12T08:00:05Z",
                "type": "event_msg",
                "payload": {
                    "type": "user_message",
                    "message": "Add rate limiting middleware"
                }
            })
            .to_string(),
            json!({
                "timestamp": "2026-12-12T08:00:08Z",
                "type": "response_item",
                "payload": {
                    "type": "function_call",
                    "call_id": "call_1",
                    "name": "exec_command",
                    "arguments": "{\"cmd\":\"cargo test\"}"
                }
            })
            .to_string(),
            json!({
                "timestamp": "2026-12-12T08:00:10Z",
                "type": "event_msg",
                "payload": {
                    "type": "token_count",
                    "info": {
                        "total_token_usage": {
                            "input_tokens": 4000,
                            "cached_input_tokens": 1500,
                            "output_tokens": 300
                        }
                    }
                }
            })
            .to_string(),
            // Truncated trailing line simulating active write
            r#"{"timestamp":"2026-12-12T08:00:12Z","type":"event_msg""#.to_string(),
        ];

        let file = rollout_dir.join("rollout-2026-12-12T08-00-00-codex-uuid-123.jsonl");
        fs::write(&file, lines.join("\n")).unwrap();

        let running = vec![RunningContainer {
            id: "c0de12345678".to_string(),
            name: "focused_babbage".to_string(),
            image: "my-codex-image".to_string(),
            status: "Up 1 minute".to_string(),
            tool: Some("codex".to_string()),
            profile: Some("default".to_string()),
            workspace: Some("/Users/dev/IdeaProjects/api".to_string()),
            workspace_name: Some("IdeaProjects-api".to_string()),
            session_id: None,
            ssh_enabled: None,
            extra_mounts: Vec::new(),
        }];

        let sessions = scan_all_sessions(&store, None, Some(SessionTool::Codex), &running);
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(s.tool, SessionTool::Codex);
        assert_eq!(s.session_id, "codex-uuid-123");
        assert_eq!(s.git_branch.as_deref(), Some("feat/auth"));
        assert_eq!(
            s.first_prompt.as_deref(),
            Some("Add rate limiting middleware")
        );
        assert_eq!(s.tokens.input_tokens, 4000);
        assert_eq!(s.tokens.cache_read_tokens, 1500);
        assert_eq!(s.tokens.output_tokens, 300);
        assert!(s.is_live());
        assert_eq!(
            s.state,
            SessionState::RunningTool {
                tool: "exec_command".to_string()
            }
        );
    }

    #[test]
    fn parses_legacy_unwrapped_codex_rollout_and_extracts_cwd() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();

        let rollout_dir = paths
            .codex_config
            .join("sessions")
            .join("2025")
            .join("09")
            .join("06");
        fs::create_dir_all(&rollout_dir).unwrap();

        let lines = [
            json!({
                "id": "56982848-legacy-uuid",
                "timestamp": "2025-09-06T12:00:00Z",
                "instructions": null,
                "git": { "branch": "legacy-branch" }
            })
            .to_string(),
            json!({
                "type": "message",
                "role": "user",
                "content": [
                    {
                        "type": "input_text",
                        "text": "<environment_context>\n  <cwd>/workspace/IdeaProjects-old-app</cwd>\n</environment_context>"
                    }
                ]
            })
            .to_string(),
            json!({
                "type": "message",
                "role": "user",
                "content": [
                    { "type": "input_text", "text": "Fix webpack config" }
                ]
            })
            .to_string(),
            json!({
                "type": "local_shell_call",
                "call_id": "sh_1",
                "action": { "working_directory": "/workspace/IdeaProjects-old-app", "command": ["npm", "test"] }
            })
            .to_string(),
            json!({
                "type": "message",
                "role": "assistant",
                "content": [
                    { "type": "output_text", "text": "Updated webpack config." }
                ]
            })
            .to_string(),
        ];

        let file = rollout_dir.join("rollout-2025-09-06T12-00-00-56982848-legacy-uuid.jsonl");
        fs::write(&file, lines.join("\n")).unwrap();

        let sessions = scan_all_sessions(&store, None, Some(SessionTool::Codex), &[]);
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(s.session_id, "56982848-legacy-uuid");
        assert_eq!(s.workspace_name, "IdeaProjects-old-app");
        assert_eq!(s.git_branch.as_deref(), Some("legacy-branch"));
        assert_eq!(s.first_prompt.as_deref(), Some("Fix webpack config"));
        assert_eq!(s.message_count, 2);
        assert_eq!(s.recent_turns.len(), 3);
    }
}
