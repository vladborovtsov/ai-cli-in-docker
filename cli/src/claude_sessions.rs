use crate::config::ProfileStore;
use crate::docker::RunningContainer;
use crate::hooks::{load_hook_statuses, HookStatus};
use anyhow::Result;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

const MAX_RECENT_TURNS: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionState {
    WaitingPermission {
        tool: Option<String>,
        message: Option<String>,
    },
    RunningTool {
        tool: String,
    },
    Thinking,
    WaitingForInput,
    Idle,
    Ended,
}

impl SessionState {
    pub fn short_label(&self) -> String {
        match self {
            Self::WaitingPermission { tool: Some(t), .. } => format!("PERM: {t}"),
            Self::WaitingPermission { tool: None, .. } => "PERM REQ".to_string(),
            Self::RunningTool { tool } => format!("TOOL: {tool}"),
            Self::Thinking => "THINKING".to_string(),
            Self::WaitingForInput => "READY".to_string(),
            Self::Idle => "IDLE".to_string(),
            Self::Ended => "ENDED".to_string(),
        }
    }

    pub fn sort_priority(&self) -> u8 {
        match self {
            Self::WaitingPermission { .. } => 0,
            Self::RunningTool { .. } => 1,
            Self::Thinking => 2,
            Self::WaitingForInput => 3,
            Self::Idle => 4,
            Self::Ended => 5,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateSource {
    Hook,
    Transcript,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
}

impl TokenUsage {
    pub fn total(&self) -> u64 {
        self.input_tokens
            + self.output_tokens
            + self.cache_read_tokens
            + self.cache_creation_tokens
    }

    pub fn format_compact(&self) -> String {
        let total = self.total();
        if total >= 1_000_000 {
            format!("{:.1}M", total as f64 / 1_000_000.0)
        } else if total >= 1_000 {
            format!("{:.1}k", total as f64 / 1_000.0)
        } else {
            total.to_string()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionTurn {
    pub role: String,
    pub timestamp: Option<DateTime<Utc>>,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaudeSession {
    pub session_id: String,
    pub custom_title: Option<String>,
    pub slug: Option<String>,
    pub profile: String,
    pub project_dir_encoded: String,
    pub container_cwd: Option<String>,
    pub workspace_name: String,
    pub host_workspace: Option<PathBuf>,
    pub git_branch: Option<String>,
    pub summary: Option<String>,
    pub first_prompt: Option<String>,
    pub last_prompt: Option<String>,
    pub message_count: usize,
    pub tokens: TokenUsage,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub state: SessionState,
    pub state_source: StateSource,
    pub live_container: Option<RunningContainer>,
    pub recent_turns: Vec<SessionTurn>,
    pub transcript_path: Option<PathBuf>,
}

impl ClaudeSession {
    pub fn is_live(&self) -> bool {
        self.live_container.is_some()
    }

    /// Best human-readable session name: custom `/rename` title -> auto slug -> short session ID.
    pub fn display_session_name(&self) -> String {
        if let Some(name) = self.custom_title.as_deref().filter(|s| !s.is_empty()) {
            return name.to_string();
        }
        if let Some(slug) = self.slug.as_deref().filter(|s| !s.is_empty()) {
            return slug.to_string();
        }
        self.session_id.chars().take(8).collect()
    }

    pub fn display_workspace_full(&self, store: &ProfileStore) -> String {
        if let Some(host) = &self.host_workspace {
            return store.format_display_path(host);
        }
        if let Some(cwd) = self.container_cwd.as_deref().filter(|s| !s.is_empty()) {
            return cwd.to_string();
        }
        self.workspace_name.clone()
    }

    pub fn title(&self) -> &str {
        self.summary
            .as_deref()
            .or(self.last_prompt.as_deref())
            .or(self.first_prompt.as_deref())
            .unwrap_or("(no prompt yet)")
    }
}

#[derive(Debug, Clone)]
pub struct ParsedTranscript {
    pub session_id: String,
    pub custom_title: Option<String>,
    pub slug: Option<String>,
    pub cwd: Option<String>,
    pub git_branch: Option<String>,
    pub summary: Option<String>,
    pub first_prompt: Option<String>,
    pub last_prompt: Option<String>,
    pub message_count: usize,
    pub tokens: TokenUsage,
    pub started_at: Option<DateTime<Utc>>,
    pub updated_at: Option<DateTime<Utc>>,
    pub inferred_state: SessionState,
    pub recent_turns: Vec<SessionTurn>,
    pub is_sidechain: bool,
}

#[derive(Debug, Clone, Default)]
struct IndexEntryMeta {
    custom_title: Option<String>,
    summary: Option<String>,
    git_branch: Option<String>,
    project_path: Option<String>,
}

fn load_sessions_index(project_dir: &Path) -> HashMap<String, IndexEntryMeta> {
    let mut map = HashMap::new();
    let index_path = project_dir.join("sessions-index.json");
    let Ok(content) = fs::read_to_string(&index_path) else {
        return map;
    };
    let Ok(val) = serde_json::from_str::<Value>(&content) else {
        return map;
    };
    let Some(entries) = val.get("entries").and_then(Value::as_array) else {
        return map;
    };
    for entry in entries {
        let Some(sid) = entry.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if sid.is_empty() {
            continue;
        }
        let meta = IndexEntryMeta {
            custom_title: entry
                .get("customTitle")
                .and_then(Value::as_str)
                .map(collapse_whitespace)
                .filter(|s| !s.is_empty()),
            summary: entry
                .get("summary")
                .and_then(Value::as_str)
                .map(collapse_whitespace)
                .filter(|s| !s.is_empty()),
            git_branch: entry
                .get("gitBranch")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            project_path: entry
                .get("projectPath")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        };
        map.insert(sid.to_string(), meta);
    }
    map
}

pub fn scan_all_sessions(
    store: &ProfileStore,
    profile_filter: Option<&str>,
    running_containers: &[RunningContainer],
) -> Vec<ClaudeSession> {
    let known_workspaces = store.known_workspace_map();
    let profiles: Vec<String> = match profile_filter {
        Some(p) => vec![p.to_string()],
        None => store.list_profiles(),
    };

    let mut sessions = Vec::new();
    let mut seen_ids: HashSet<(String, String)> = HashSet::new();

    for profile in profiles {
        let paths = store.profile_paths(&profile);
        let claude_dir = &paths.claude_config;
        if !claude_dir.is_dir() {
            continue;
        }

        let hook_statuses = load_hook_statuses(claude_dir);
        let projects_dir = claude_dir.join("projects");

        if let Ok(proj_entries) = fs::read_dir(&projects_dir) {
            for proj_entry in proj_entries.flatten() {
                let proj_path = proj_entry.path();
                if !proj_path.is_dir() {
                    continue;
                }
                let encoded_dir = proj_entry.file_name().to_string_lossy().into_owned();
                let index_meta = load_sessions_index(&proj_path);
                let Ok(file_entries) = fs::read_dir(&proj_path) else {
                    continue;
                };

                for file_entry in file_entries.flatten() {
                    let path = file_entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                        continue;
                    }
                    // Skip agent sidechain logs like `agent-xxxx.jsonl`
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        if stem.starts_with("agent-") {
                            continue;
                        }
                    }

                    let Ok(parsed) = parse_transcript_file(&path) else {
                        continue;
                    };
                    if parsed.is_sidechain && parsed.message_count == 0 {
                        continue;
                    }

                    let idx = index_meta.get(&parsed.session_id);
                    let container_cwd = parsed
                        .cwd
                        .or_else(|| idx.and_then(|m| m.project_path.clone()));
                    let workspace_name =
                        extract_workspace_name(container_cwd.as_deref(), &encoded_dir);
                    let host_workspace = known_workspaces.get(&workspace_name).cloned();
                    let hook = hook_statuses.get(&parsed.session_id);

                    let custom_title = parsed
                        .custom_title
                        .or_else(|| idx.and_then(|m| m.custom_title.clone()));
                    let summary = parsed
                        .summary
                        .or_else(|| idx.and_then(|m| m.summary.clone()));
                    let git_branch = parsed
                        .git_branch
                        .or_else(|| idx.and_then(|m| m.git_branch.clone()));

                    seen_ids.insert((profile.clone(), parsed.session_id.clone()));

                    let updated_at = match (parsed.updated_at, hook.and_then(|h| h.updated_at)) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => file_mtime_utc(&path),
                    };

                    sessions.push(ClaudeSession {
                        session_id: parsed.session_id,
                        custom_title,
                        slug: parsed.slug,
                        profile: profile.clone(),
                        project_dir_encoded: encoded_dir.clone(),
                        container_cwd,
                        workspace_name,
                        host_workspace,
                        git_branch,
                        summary,
                        first_prompt: parsed.first_prompt,
                        last_prompt: parsed.last_prompt,
                        message_count: parsed.message_count,
                        tokens: parsed.tokens,
                        started_at: parsed.started_at,
                        updated_at,
                        state: parsed.inferred_state,
                        state_source: StateSource::Transcript,
                        live_container: None,
                        recent_turns: parsed.recent_turns,
                        transcript_path: Some(path),
                    });
                }
            }
        }

        // Also surface brand-new hook-only sessions (e.g., SessionStart fired before first prompt)
        for (sid, hook) in &hook_statuses {
            if seen_ids.contains(&(profile.clone(), sid.clone())) {
                continue;
            }
            let workspace_name = extract_workspace_name(hook.cwd.as_deref(), "");
            let host_workspace = known_workspaces.get(&workspace_name).cloned();
            let state = hook_to_session_state(hook);
            sessions.push(ClaudeSession {
                session_id: sid.clone(),
                custom_title: None,
                slug: None,
                profile: profile.clone(),
                project_dir_encoded: String::new(),
                container_cwd: hook.cwd.clone(),
                workspace_name,
                host_workspace,
                git_branch: None,
                summary: None,
                first_prompt: None,
                last_prompt: None,
                message_count: 0,
                tokens: TokenUsage::default(),
                started_at: hook.updated_at,
                updated_at: hook.updated_at,
                state,
                state_source: StateSource::Hook,
                live_container: None,
                recent_turns: Vec::new(),
                transcript_path: None,
            });
        }
    }

    // Correlate running Docker containers and apply hook state priority
    correlate_containers_and_hooks(store, &mut sessions, running_containers);

    // Sort: live containers first (permission requests at very top), then most recently updated
    sessions.sort_by(|a, b| {
        b.is_live()
            .cmp(&a.is_live())
            .then_with(|| {
                if a.is_live() && b.is_live() {
                    a.state.sort_priority().cmp(&b.state.sort_priority())
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });

    sessions
}

fn correlate_containers_and_hooks(
    store: &ProfileStore,
    sessions: &mut [ClaudeSession],
    running_containers: &[RunningContainer],
) {
    let claude_containers: Vec<&RunningContainer> = running_containers
        .iter()
        .filter(|c| {
            c.tool
                .as_deref()
                .map(|t| t.starts_with("claude"))
                .unwrap_or(false)
                || c.image.contains("claude")
        })
        .collect();

    // Cache hook statuses per profile
    let mut hooks_by_profile: HashMap<String, HashMap<String, HookStatus>> = HashMap::new();
    for s in sessions.iter() {
        hooks_by_profile
            .entry(s.profile.clone())
            .or_insert_with(|| load_hook_statuses(&store.profile_paths(&s.profile).claude_config));
    }

    // Sort indices by updated_at descending so workspace fallback binds to the most recent session
    let mut order: Vec<usize> = (0..sessions.len()).collect();
    order.sort_by(|&a, &b| sessions[b].updated_at.cmp(&sessions[a].updated_at));

    let mut claimed_containers: HashSet<String> = HashSet::new();

    // Pass 1: exact match via container session_id label or hook hostname == container ID
    for &idx in &order {
        let s = &mut sessions[idx];
        let hook = hooks_by_profile
            .get(&s.profile)
            .and_then(|m| m.get(&s.session_id));

        if let Some(c) = claude_containers.iter().find(|c| {
            if claimed_containers.contains(&c.id) {
                return false;
            }
            if c.session_id.as_deref() == Some(s.session_id.as_str()) {
                return true;
            }
            if let Some(host) = hook.and_then(|h| h.hostname.as_deref()) {
                return !host.is_empty()
                    && (c.id.starts_with(host) || host.starts_with(&c.id));
            }
            false
        }) {
            claimed_containers.insert(c.id.clone());
            if s.host_workspace.is_none() {
                if let Some(ws) = &c.workspace {
                    s.host_workspace = Some(PathBuf::from(ws));
                }
            }
            s.live_container = Some((*c).clone());
        }
    }

    // Pass 2: match remaining running Claude containers by profile + workspace_name
    for &idx in &order {
        let s = &mut sessions[idx];
        if s.live_container.is_some() {
            continue;
        }
        if let Some(c) = claude_containers.iter().find(|c| {
            if claimed_containers.contains(&c.id) {
                return false;
            }
            let profile_ok = c
                .profile
                .as_deref()
                .map(|p| p == s.profile)
                .unwrap_or(true);
            let ws_ok = c
                .workspace_name
                .as_deref()
                .map(|w| w == s.workspace_name)
                .unwrap_or(false);
            profile_ok && ws_ok
        }) {
            claimed_containers.insert(c.id.clone());
            if s.host_workspace.is_none() {
                if let Some(ws) = &c.workspace {
                    s.host_workspace = Some(PathBuf::from(ws));
                }
            }
            s.live_container = Some((*c).clone());
        }
    }

    // Pass 3: reconcile final SessionState from HookStatus + Transcript + Live Container status
    for s in sessions.iter_mut() {
        let hook = hooks_by_profile
            .get(&s.profile)
            .and_then(|m| m.get(&s.session_id));

        if let Some(h) = hook {
            let hook_is_fresh = match (h.updated_at, s.updated_at) {
                (Some(ht), Some(st)) => ht + Duration::seconds(3) >= st,
                (Some(_), None) => true,
                _ => false,
            };
            if hook_is_fresh || s.live_container.is_some() {
                let hook_state = hook_to_session_state(h);
                if s.live_container.is_some() {
                    s.state = hook_state;
                    s.state_source = StateSource::Hook;
                    continue;
                } else if hook_state == SessionState::Ended {
                    s.state = SessionState::Ended;
                    s.state_source = StateSource::Hook;
                    continue;
                }
            }
        }

        // If no container is currently running for this session, downgrade transient live states
        // so closed/killed containers don't appear stuck in "Running Tool" or "Thinking".
        if s.live_container.is_none() {
            match s.state {
                SessionState::WaitingPermission { .. }
                | SessionState::RunningTool { .. }
                | SessionState::Thinking
                | SessionState::WaitingForInput => {
                    s.state = SessionState::Idle;
                }
                SessionState::Idle | SessionState::Ended => {}
            }
        }
    }
}

fn hook_to_session_state(hook: &HookStatus) -> SessionState {
    match hook.status.as_str() {
        "waiting_permission" => SessionState::WaitingPermission {
            tool: hook.tool_name.clone(),
            message: hook.message.clone(),
        },
        "tool_use" => SessionState::RunningTool {
            tool: hook
                .tool_name
                .clone()
                .unwrap_or_else(|| "tool".to_string()),
        },
        "thinking" => SessionState::Thinking,
        "waiting_input" => SessionState::WaitingForInput,
        "ended" => SessionState::Ended,
        _ => SessionState::Idle,
    }
}

/// Parses a single Claude Code JSONL session transcript file.
/// Resilient to partial or truncated lines being actively flushed to disk.
pub fn parse_transcript_file(path: &Path) -> Result<ParsedTranscript> {
    let file = File::open(path)?;
    let reader = BufReader::new(file);

    let fallback_id = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown")
        .to_string();

    let mut session_id = fallback_id;
    let mut custom_title: Option<String> = None;
    let mut slug: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut git_branch: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut first_prompt: Option<String> = None;
    let mut last_prompt: Option<String> = None;
    let mut message_count: usize = 0;
    let mut started_at: Option<DateTime<Utc>> = None;
    let mut updated_at: Option<DateTime<Utc>> = None;
    let mut is_sidechain = false;

    // Deduplicate assistant usage by message id (streaming updates share the same id)
    let mut usage_by_msg_id: HashMap<String, TokenUsage> = HashMap::new();
    let mut anon_usage_idx: usize = 0;

    // Track pending tool_use blocks -> tool_name
    let mut pending_tools: Vec<(String, String)> = Vec::new();
    let mut last_event_kind: Option<LastEvent> = None;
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
            // Ignore partially-flushed trailing JSON lines gracefully
            continue;
        };

        if let Some(sid) = val.get("sessionId").and_then(Value::as_str) {
            if !sid.is_empty() {
                session_id = sid.to_string();
            }
        }
        if let Some(c) = val.get("cwd").and_then(Value::as_str) {
            if !c.is_empty() {
                cwd = Some(c.to_string());
            }
        }
        if let Some(b) = val.get("gitBranch").and_then(Value::as_str) {
            if !b.is_empty() {
                git_branch = Some(b.to_string());
            }
        }
        if let Some(sl) = val.get("slug").and_then(Value::as_str) {
            if !sl.is_empty() {
                slug = Some(sl.to_string());
            }
        }
        if val.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            is_sidechain = true;
        }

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
        match entry_type {
            "custom-title" => {
                if let Some(t) = val.get("customTitle").and_then(Value::as_str) {
                    let clean = collapse_whitespace(t);
                    if !clean.is_empty() {
                        custom_title = Some(clean);
                    }
                }
            }
            "agent-name" => {
                if let Some(t) = val.get("agentName").and_then(Value::as_str) {
                    let clean = collapse_whitespace(t);
                    if !clean.is_empty() && custom_title.is_none() {
                        custom_title = Some(clean);
                    }
                }
            }
            "summary" => {
                if let Some(s) = val.get("summary").and_then(Value::as_str) {
                    let clean = collapse_whitespace(s);
                    if !clean.is_empty() {
                        summary = Some(clean);
                    }
                }
            }
            "user" => {
                let is_meta = val.get("isMeta").and_then(Value::as_bool).unwrap_or(false);
                if let Some(content) = val.pointer("/message/content") {
                    let (text_opt, tool_result_ids) = extract_user_content(content);

                    for tid in &tool_result_ids {
                        pending_tools.retain(|(id, _)| id != tid);
                    }

                    if !tool_result_ids.is_empty() {
                        last_event_kind = Some(LastEvent::ToolResult);
                    }

                    if let Some(text) = text_opt {
                        let clean = collapse_whitespace(&text);
                        if !clean.is_empty() && !is_meta && !is_internal_command_xml(&clean) {
                            message_count += 1;
                            if first_prompt.is_none() {
                                first_prompt = Some(truncate_chars(&clean, 140));
                            }
                            last_prompt = Some(truncate_chars(&clean, 140));
                            last_event_kind = Some(LastEvent::UserPrompt);
                            push_turn(&mut turns, "user", ts, truncate_chars(&clean, 240));
                        }
                    }
                }
            }
            "assistant" => {
                if let Some(msg) = val.get("message") {
                    if let Some(usage) = msg.get("usage") {
                        let msg_key = msg
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .unwrap_or_else(|| {
                                anon_usage_idx += 1;
                                format!("anon-{anon_usage_idx}")
                            });
                        let tu = TokenUsage {
                            input_tokens: usage
                                .get("input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            output_tokens: usage
                                .get("output_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            cache_read_tokens: usage
                                .get("cache_read_input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            cache_creation_tokens: usage
                                .get("cache_creation_input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                        };
                        usage_by_msg_id.insert(msg_key, tu);
                    }

                    let stop_reason = msg.get("stop_reason").and_then(Value::as_str);

                    if let Some(content) = msg.get("content") {
                        let (text_opt, tools) = extract_assistant_content(content);
                        if !tools.is_empty() {
                            for (tid, tname) in tools {
                                pending_tools.retain(|(id, _)| id != &tid);
                                pending_tools.push((tid, tname.clone()));
                                push_turn(&mut turns, "tool", ts, format!("Called tool: {tname}"));
                            }
                            last_event_kind = Some(LastEvent::ToolUse);
                        }
                        if let Some(text) = text_opt {
                            let clean = collapse_whitespace(&text);
                            if !clean.is_empty() {
                                message_count += 1;
                                push_turn(
                                    &mut turns,
                                    "assistant",
                                    ts,
                                    truncate_chars(&clean, 240),
                                );
                                if pending_tools.is_empty() {
                                    last_event_kind = Some(LastEvent::AssistantText);
                                }
                            }
                        }
                    }

                    if stop_reason == Some("end_turn") {
                        pending_tools.clear();
                        last_event_kind = Some(LastEvent::AssistantText);
                    }
                }
            }
            _ => {}
        }
    }

    let mut total_tokens = TokenUsage::default();
    for u in usage_by_msg_id.values() {
        total_tokens.input_tokens += u.input_tokens;
        total_tokens.output_tokens += u.output_tokens;
        total_tokens.cache_read_tokens += u.cache_read_tokens;
        total_tokens.cache_creation_tokens += u.cache_creation_tokens;
    }

    let inferred_state = if let Some((_, tool)) = pending_tools.last() {
        SessionState::RunningTool { tool: tool.clone() }
    } else {
        match last_event_kind {
            Some(LastEvent::UserPrompt | LastEvent::ToolResult) => SessionState::Thinking,
            Some(LastEvent::ToolUse) => SessionState::Thinking,
            Some(LastEvent::AssistantText) => SessionState::WaitingForInput,
            None => SessionState::Idle,
        }
    };

    if updated_at.is_none() {
        updated_at = file_mtime_utc(path);
    }

    Ok(ParsedTranscript {
        session_id,
        custom_title,
        slug,
        cwd,
        git_branch,
        summary,
        first_prompt,
        last_prompt,
        message_count,
        tokens: total_tokens,
        started_at,
        updated_at,
        inferred_state,
        recent_turns: turns,
        is_sidechain,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LastEvent {
    UserPrompt,
    ToolResult,
    ToolUse,
    AssistantText,
}

fn push_turn(turns: &mut Vec<SessionTurn>, role: &str, ts: Option<DateTime<Utc>>, text: String) {
    turns.push(SessionTurn {
        role: role.to_string(),
        timestamp: ts,
        text,
    });
    if turns.len() > MAX_RECENT_TURNS {
        let excess = turns.len() - MAX_RECENT_TURNS;
        turns.drain(0..excess);
    }
}

fn extract_user_content(content: &Value) -> (Option<String>, Vec<String>) {
    let mut text_parts = Vec::new();
    let mut tool_results = Vec::new();

    match content {
        Value::String(s) => {
            if !s.trim().is_empty() {
                text_parts.push(s.clone());
            }
        }
        Value::Array(arr) => {
            for block in arr {
                let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                if btype == "text" {
                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                        if !t.trim().is_empty() {
                            text_parts.push(t.to_string());
                        }
                    }
                } else if btype == "tool_result" {
                    if let Some(tid) = block.get("tool_use_id").and_then(Value::as_str) {
                        tool_results.push(tid.to_string());
                    }
                }
            }
        }
        _ => {}
    }

    let text = if text_parts.is_empty() {
        None
    } else {
        Some(text_parts.join(" "))
    };
    (text, tool_results)
}

fn extract_assistant_content(content: &Value) -> (Option<String>, Vec<(String, String)>) {
    let mut text_parts = Vec::new();
    let mut tools = Vec::new();

    if let Value::Array(arr) = content {
        for block in arr {
            let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
            if btype == "text" {
                if let Some(t) = block.get("text").and_then(Value::as_str) {
                    if !t.trim().is_empty() {
                        text_parts.push(t.to_string());
                    }
                }
            } else if btype == "tool_use" {
                let id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                tools.push((id, name));
            }
        }
    } else if let Value::String(s) = content {
        if !s.trim().is_empty() {
            text_parts.push(s.clone());
        }
    }

    let text = if text_parts.is_empty() {
        None
    } else {
        Some(text_parts.join(" "))
    };
    (text, tools)
}

fn extract_workspace_name(container_cwd: Option<&str>, encoded_dir: &str) -> String {
    if let Some(cwd) = container_cwd {
        if let Some(rest) = cwd.strip_prefix("/workspace/") {
            let first = rest.split('/').next().unwrap_or(rest);
            if !first.is_empty() {
                return first.to_string();
            }
        }
        if let Some(name) = Path::new(cwd).file_name().and_then(|n| n.to_str()) {
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    if let Some(rest) = encoded_dir.strip_prefix("-workspace-") {
        if !rest.is_empty() {
            return rest.to_string();
        }
    }
    if !encoded_dir.is_empty() {
        encoded_dir.trim_start_matches('-').to_string()
    } else {
        "workspace".to_string()
    }
}

fn is_internal_command_xml(text: &str) -> bool {
    text.starts_with("<command-name>")
        || text.starts_with("<local-command-stdout>")
        || text.starts_with("<system-reminder>")
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

fn file_mtime_utc(path: &Path) -> Option<DateTime<Utc>> {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(DateTime::<Utc>::from)
}

pub fn format_relative_time(ts: Option<DateTime<Utc>>) -> String {
    let Some(t) = ts else {
        return "-".to_string();
    };
    let delta = Utc::now().signed_duration_since(t);
    let secs = delta.num_seconds();
    if secs < 0 {
        return "now".to_string();
    }
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86_400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86_400)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::{status_dir_path, HookStatus};
    use serde_json::json;
    use tempfile::TempDir;

    #[test]
    fn parses_transcript_tool_use_tokens_and_truncated_line() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("sess-1.jsonl");
        let lines = vec![
            json!({
                "type": "user",
                "sessionId": "sess-1",
                "cwd": "/workspace/IdeaProjects-demo",
                "gitBranch": "feat/rust",
                "timestamp": "2026-12-11T07:00:00Z",
                "message": { "role": "user", "content": "Refactor the parser" }
            })
            .to_string(),
            json!({
                "type": "assistant",
                "sessionId": "sess-1",
                "timestamp": "2026-12-11T07:00:05Z",
                "message": {
                    "id": "msg_1",
                    "role": "assistant",
                    "usage": { "input_tokens": 1000, "output_tokens": 200, "cache_read_input_tokens": 500 },
                    "content": [
                        { "type": "text", "text": "Let me inspect the files." },
                        { "type": "tool_use", "id": "tu_1", "name": "Bash", "input": { "command": "ls" } }
                    ]
                }
            })
            .to_string(),
            // Duplicate message id with updated output tokens (streaming chunk)
            json!({
                "type": "assistant",
                "sessionId": "sess-1",
                "timestamp": "2026-12-11T07:00:06Z",
                "message": {
                    "id": "msg_1",
                    "role": "assistant",
                    "usage": { "input_tokens": 1000, "output_tokens": 250, "cache_read_input_tokens": 500 },
                    "content": []
                }
            })
            .to_string(),
            // Truncated trailing line simulating mid-write flush
            r#"{"type":"progress","partial":tru"#.to_string(),
        ];
        fs::write(&file, lines.join("\n")).unwrap();

        let parsed = parse_transcript_file(&file).unwrap();
        assert_eq!(parsed.session_id, "sess-1");
        assert_eq!(parsed.git_branch.as_deref(), Some("feat/rust"));
        assert_eq!(parsed.first_prompt.as_deref(), Some("Refactor the parser"));
        assert_eq!(parsed.tokens.input_tokens, 1000);
        assert_eq!(parsed.tokens.output_tokens, 250);
        assert_eq!(parsed.tokens.cache_read_tokens, 500);
        assert_eq!(
            parsed.inferred_state,
            SessionState::RunningTool {
                tool: "Bash".to_string()
            }
        );
    }

    #[test]
    fn correlates_hook_permission_state_and_live_container() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();

        let proj_dir = paths.claude_config.join("projects").join("-workspace-my-app");
        fs::create_dir_all(&proj_dir).unwrap();
        let transcript = proj_dir.join("sess-live.jsonl");
        let t_line = json!({
            "type": "user",
            "sessionId": "sess-live",
            "cwd": "/workspace/my-app",
            "gitBranch": "main",
            "timestamp": "2026-12-11T07:00:00Z",
            "message": { "role": "user", "content": "Run tests" }
        });
        fs::write(&transcript, format!("{t_line}\n")).unwrap();

        let status_dir = status_dir_path(&paths.claude_config);
        fs::create_dir_all(&status_dir).unwrap();
        let hook = HookStatus {
            session_id: "sess-live".to_string(),
            status: "waiting_permission".to_string(),
            event: "PermissionRequest".to_string(),
            tool_name: Some("Bash".to_string()),
            notification_type: None,
            message: Some("Allow running cargo test?".to_string()),
            cwd: Some("/workspace/my-app".to_string()),
            hostname: Some("abc123def456".to_string()),
            tmux_session: Some("my_app".to_string()),
            profile: Some("default".to_string()),
            updated_at: Some(
                DateTime::parse_from_rfc3339("2026-12-11T07:00:10Z")
                    .unwrap()
                    .with_timezone(&Utc),
            ),
        };
        fs::write(
            status_dir.join("sess-live.json"),
            serde_json::to_string(&hook).unwrap(),
        )
        .unwrap();

        let running = vec![RunningContainer {
            id: "abc123def456".to_string(),
            name: "hungry_turing".to_string(),
            image: "my-claude-image".to_string(),
            status: "Up 3 minutes".to_string(),
            tool: Some("claude".to_string()),
            profile: Some("default".to_string()),
            workspace: Some("/Users/dev/my-app".to_string()),
            workspace_name: Some("my-app".to_string()),
            session_id: None,
        }];

        let sessions = scan_all_sessions(&store, None, &running);
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert!(s.is_live());
        assert_eq!(s.state_source, StateSource::Hook);
        assert_eq!(
            s.state,
            SessionState::WaitingPermission {
                tool: Some("Bash".to_string()),
                message: Some("Allow running cargo test?".to_string())
            }
        );
        assert_eq!(
            s.host_workspace.as_deref(),
            Some(Path::new("/Users/dev/my-app"))
        );
    }

    #[test]
    fn non_live_sessions_downgrade_active_transcript_state_to_idle() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();
        let proj_dir = paths.claude_config.join("projects").join("-workspace-old");
        fs::create_dir_all(&proj_dir).unwrap();
        let t_line = json!({
            "type": "user",
            "sessionId": "sess-old",
            "cwd": "/workspace/old",
            "timestamp": "2026-12-10T07:00:00Z",
            "message": { "role": "user", "content": "Hello" }
        });
        fs::write(proj_dir.join("sess-old.jsonl"), format!("{t_line}\n")).unwrap();

        let sessions = scan_all_sessions(&store, None, &[]);
        assert_eq!(sessions.len(), 1);
        assert!(!sessions[0].is_live());
        assert_eq!(sessions[0].state, SessionState::Idle);
    }

    #[test]
    fn resolves_session_name_from_custom_title_index_and_slug() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();
        let proj_dir = paths.claude_config.join("projects").join("-workspace-proj");
        fs::create_dir_all(&proj_dir).unwrap();

        // Index supplies customTitle for sess-index, while sess-renamed overrides it in JSONL
        let index = json!({
            "version": 1,
            "entries": [
                {
                    "sessionId": "sess-index",
                    "customTitle": "Index Custom Name",
                    "summary": "Index Summary",
                    "gitBranch": "dev"
                },
                {
                    "sessionId": "sess-renamed",
                    "customTitle": "Old Name"
                }
            ]
        });
        fs::write(
            proj_dir.join("sessions-index.json"),
            serde_json::to_string(&index).unwrap(),
        )
        .unwrap();

        fs::write(
            proj_dir.join("sess-index.jsonl"),
            format!(
                "{}\n",
                json!({
                    "type": "user",
                    "sessionId": "sess-index",
                    "slug": "auto-slug-one",
                    "cwd": "/workspace/proj",
                    "timestamp": "2026-12-11T07:00:00Z",
                    "message": { "role": "user", "content": "Hello" }
                })
            ),
        )
        .unwrap();

        fs::write(
            proj_dir.join("sess-renamed.jsonl"),
            format!(
                "{}\n{}\n",
                json!({
                    "type": "user",
                    "sessionId": "sess-renamed",
                    "slug": "auto-slug-two",
                    "cwd": "/workspace/proj",
                    "timestamp": "2026-12-11T07:01:00Z",
                    "message": { "role": "user", "content": "Refactor" }
                }),
                json!({
                    "type": "custom-title",
                    "sessionId": "sess-renamed",
                    "customTitle": "Latest Renamed Title"
                })
            ),
        )
        .unwrap();

        fs::write(
            proj_dir.join("sess-slug.jsonl"),
            format!(
                "{}\n",
                json!({
                    "type": "user",
                    "sessionId": "sess-slug",
                    "slug": "clever-bouncing-otter",
                    "cwd": "/workspace/proj",
                    "timestamp": "2026-12-11T07:02:00Z",
                    "message": { "role": "user", "content": "Investigate bug" }
                })
            ),
        )
        .unwrap();

        let sessions = scan_all_sessions(&store, None, &[]);
        assert_eq!(sessions.len(), 3);

        let by_id: HashMap<&str, &ClaudeSession> = sessions
            .iter()
            .map(|s| (s.session_id.as_str(), s))
            .collect();

        assert_eq!(by_id["sess-index"].display_session_name(), "Index Custom Name");
        assert_eq!(by_id["sess-index"].git_branch.as_deref(), Some("dev"));
        assert_eq!(
            by_id["sess-renamed"].display_session_name(),
            "Latest Renamed Title"
        );
        assert_eq!(
            by_id["sess-slug"].display_session_name(),
            "clever-bouncing-otter"
        );
    }
}
