pub mod antigravity;
pub mod cache;
pub mod claude;
pub mod codex;
pub mod opencode;

pub use cache::SessionCache;

use crate::config::ProfileStore;
use crate::docker::{RunningContainer, Tool};
use crate::hooks::{load_hook_statuses, HookStatus};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_RECENT_TURNS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionTool {
    Claude,
    Codex,
    OpenCode,
    Antigravity,
}

impl SessionTool {
    pub fn from_filter(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "opencode" => Some(Self::OpenCode),
            "antigravity" | "agy" | "gemini" => Some(Self::Antigravity),
            _ => None,
        }
    }

    pub fn from_container(c: &RunningContainer) -> Option<Self> {
        if let Some(t) = c.tool.as_deref() {
            if t.starts_with("claude") {
                return Some(Self::Claude);
            }
            if t == "codex" {
                return Some(Self::Codex);
            }
            if t == "opencode" {
                return Some(Self::OpenCode);
            }
            if t == "antigravity" || t == "agy" {
                return Some(Self::Antigravity);
            }
        }
        let img = c.image.to_ascii_lowercase();
        if img.contains("claude") {
            Some(Self::Claude)
        } else if img.contains("codex") {
            Some(Self::Codex)
        } else if img.contains("opencode") {
            Some(Self::OpenCode)
        } else if img.contains("antigravity") {
            Some(Self::Antigravity)
        } else {
            None
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::Claude => "CLAUDE",
            Self::Codex => "CODEX",
            Self::OpenCode => "OPENCODE",
            Self::Antigravity => "AGY",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "OpenAI Codex",
            Self::OpenCode => "OpenCode",
            Self::Antigravity => "Antigravity CLI",
        }
    }

    pub fn default_launch_tool(self) -> Tool {
        match self {
            Self::Claude => Tool::Claude,
            Self::Codex => Tool::Codex,
            Self::OpenCode => Tool::OpenCode,
            Self::Antigravity => Tool::Antigravity,
        }
    }

    pub fn cycle_filter(current: Option<Self>) -> Option<Self> {
        match current {
            None => Some(Self::Claude),
            Some(Self::Claude) => Some(Self::Codex),
            Some(Self::Codex) => Some(Self::OpenCode),
            Some(Self::OpenCode) => Some(Self::Antigravity),
            Some(Self::Antigravity) => None,
        }
    }

    pub fn filter_label(filter: Option<Self>) -> &'static str {
        match filter {
            None => "All Tools",
            Some(t) => t.display_name(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    #[default]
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
    Database,
    Container,
}

impl StateSource {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Hook => "hook",
            Self::Transcript => "jsonl",
            Self::Database => "sqlite",
            Self::Container => "docker",
        }
    }

    pub fn long_label(self) -> &'static str {
        match self {
            Self::Hook => "Hook (real-time)",
            Self::Transcript => "JSONL Transcript",
            Self::Database => "SQLite Database",
            Self::Container => "Live Container",
        }
    }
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
        self.input_tokens + self.output_tokens + self.cache_read_tokens + self.cache_creation_tokens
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
pub struct AiSession {
    pub tool: SessionTool,
    pub session_id: String,
    pub custom_title: Option<String>,
    pub slug: Option<String>,
    pub profile: String,
    pub project_dir_encoded: String,
    pub container_cwd: Option<String>,
    pub workspace_name: String,
    pub host_workspace: Option<PathBuf>,
    #[serde(default)]
    pub host_workspace_exists: bool,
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

impl AiSession {
    pub fn is_live(&self) -> bool {
        self.live_container.is_some()
    }

    pub fn has_missing_host_dir(&self) -> bool {
        !self.host_workspace_exists
    }

    /// Original `/workspace/<name>` mount segment recorded for this session, if any.
    /// Preserving this on resume lets pre-7b99b7b `/workspace/<basename>` sessions
    /// resume inside the exact container path expected by Claude/OpenCode.
    pub fn container_workspace_mount_name(&self) -> Option<String> {
        let cwd = self.container_cwd.as_deref()?;
        let rest = cwd.strip_prefix("/workspace/")?;
        let seg = rest.split('/').next().unwrap_or("");
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
            return None;
        }
        Some(seg.to_string())
    }

    pub fn is_blank_historical(&self) -> bool {
        !self.is_live()
            && self.message_count == 0
            && self.first_prompt.is_none()
            && self.last_prompt.is_none()
            && self.summary.is_none()
            && self.custom_title.is_none()
    }

    /// Best human-readable session name: custom title -> auto slug -> short session ID.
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

pub fn scan_all_sessions(
    store: &ProfileStore,
    profile_filter: Option<&str>,
    tool_filter: Option<SessionTool>,
    running_containers: &[RunningContainer],
) -> Vec<AiSession> {
    let mut cache = SessionCache::new();
    scan_all_sessions_cached(
        store,
        profile_filter,
        tool_filter,
        running_containers,
        &mut cache,
    )
}

pub fn scan_all_sessions_cached(
    store: &ProfileStore,
    profile_filter: Option<&str>,
    tool_filter: Option<SessionTool>,
    running_containers: &[RunningContainer],
    cache: &mut SessionCache,
) -> Vec<AiSession> {
    let known_workspaces = store.known_workspace_map();
    let profiles: Vec<String> = match profile_filter {
        Some(p) => vec![p.to_string()],
        None => store.list_profiles(),
    };

    let mut sessions = Vec::new();

    for profile in &profiles {
        if tool_filter.is_none() || tool_filter == Some(SessionTool::Claude) {
            sessions.extend(claude::scan_profile(
                store,
                profile,
                &known_workspaces,
                cache,
            ));
        }
        if tool_filter.is_none() || tool_filter == Some(SessionTool::Codex) {
            sessions.extend(codex::scan_profile(
                store,
                profile,
                &known_workspaces,
                cache,
            ));
        }
        if tool_filter.is_none() || tool_filter == Some(SessionTool::OpenCode) {
            sessions.extend(opencode::scan_profile(
                store,
                profile,
                &known_workspaces,
                cache,
            ));
        }
        if tool_filter.is_none() || tool_filter == Some(SessionTool::Antigravity) {
            sessions.extend(antigravity::scan_profile(
                store,
                profile,
                &known_workspaces,
                cache,
            ));
        }
    }

    correlate_containers_and_hooks(
        store,
        &mut sessions,
        running_containers,
        profile_filter,
        tool_filter,
        &known_workspaces,
    );

    // Resolve any newly-known host workspaces and check host directory existence once per unique path
    let mut dir_exists_cache: HashMap<PathBuf, bool> = HashMap::new();
    for s in &mut sessions {
        if s.host_workspace.is_none() {
            s.host_workspace = known_workspaces.get(&s.workspace_name).cloned();
        }
        s.host_workspace_exists = match &s.host_workspace {
            Some(p) => *dir_exists_cache
                .entry(p.clone())
                .or_insert_with(|| p.is_dir()),
            None => false,
        };
    }

    // Hide empty historical sessions (e.g., container opened and closed before any prompt/message)
    sessions.retain(|s| !s.is_blank_historical());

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
    sessions: &mut Vec<AiSession>,
    running_containers: &[RunningContainer],
    profile_filter: Option<&str>,
    tool_filter: Option<SessionTool>,
    known_workspaces: &HashMap<String, PathBuf>,
) {
    // Cache hook statuses per (tool, profile) across all 4 supported CLIs
    let mut hooks_by_tool_profile: HashMap<(SessionTool, String), HashMap<String, HookStatus>> =
        HashMap::new();
    for s in sessions.iter() {
        let config_dir = match s.tool {
            SessionTool::Claude => store.profile_paths(&s.profile).claude_config,
            SessionTool::Codex => store.profile_paths(&s.profile).codex_config,
            SessionTool::OpenCode => store.profile_paths(&s.profile).opencode_config,
            SessionTool::Antigravity => store.profile_paths(&s.profile).antigravity_config,
        };
        hooks_by_tool_profile
            .entry((s.tool, s.profile.clone()))
            .or_insert_with(|| load_hook_statuses(&config_dir));
    }

    // Sort indices by updated_at descending so workspace fallback binds to the most recent session
    let mut order: Vec<usize> = (0..sessions.len()).collect();
    order.sort_by(|&a, &b| sessions[b].updated_at.cmp(&sessions[a].updated_at));

    let mut claimed_containers: HashSet<String> = HashSet::new();

    // Pass 1: exact match via container session_id label or hook hostname == container ID
    for &idx in &order {
        let s = &mut sessions[idx];
        let hook = hooks_by_tool_profile
            .get(&(s.tool, s.profile.clone()))
            .and_then(|m| m.get(&s.session_id));

        if let Some(c) = running_containers.iter().find(|c| {
            if claimed_containers.contains(&c.id) {
                return false;
            }
            if SessionTool::from_container(c) != Some(s.tool) {
                return false;
            }
            if c.session_id.as_deref() == Some(s.session_id.as_str()) {
                return true;
            }
            if let Some(host) = hook.and_then(|h| h.hostname.as_deref()) {
                return !host.is_empty() && (c.id.starts_with(host) || host.starts_with(&c.id));
            }
            false
        }) {
            claimed_containers.insert(c.id.clone());
            if s.host_workspace.is_none() {
                if let Some(ws) = &c.workspace {
                    s.host_workspace = Some(PathBuf::from(ws));
                }
            }
            s.live_container = Some(c.clone());
        }
    }

    // Pass 2: match remaining running containers by tool + profile + workspace_name
    for &idx in &order {
        let s = &mut sessions[idx];
        if s.live_container.is_some() {
            continue;
        }
        if let Some(c) = running_containers.iter().find(|c| {
            if claimed_containers.contains(&c.id) {
                return false;
            }
            if SessionTool::from_container(c) != Some(s.tool) {
                return false;
            }
            let profile_ok = c.profile.as_deref().map(|p| p == s.profile).unwrap_or(true);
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
            s.live_container = Some(c.clone());
        }
    }

    // Pass 3: reconcile final SessionState from HookStatus + Transcript/DB + Live Container status
    for s in sessions.iter_mut() {
        let hook = hooks_by_tool_profile
            .get(&(s.tool, s.profile.clone()))
            .and_then(|m| m.get(&s.session_id));

        if let Some(h) = hook {
            let hook_is_fresh = match (h.updated_at, s.updated_at) {
                (Some(ht), Some(st)) => ht + Duration::seconds(3) >= st,
                (Some(_), None) => true,
                _ => false,
            };
            if hook_is_fresh || s.live_container.is_some() {
                let hook_state = claude::hook_to_session_state(h);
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

    // Pass 4: Synthesize live entries for any unclaimed running AI containers
    // (e.g., fresh session before first transcript flush, or Antigravity/Codex container without logs yet).
    for c in running_containers {
        if claimed_containers.contains(&c.id) {
            continue;
        }
        let Some(tool) = SessionTool::from_container(c) else {
            continue;
        };
        if let Some(tf) = tool_filter {
            if tf != tool {
                continue;
            }
        }
        let profile = c
            .profile
            .clone()
            .unwrap_or_else(|| crate::config::DEFAULT_PROFILE.to_string());
        if let Some(pf) = profile_filter {
            if pf != profile {
                continue;
            }
        }

        let workspace_name = c.workspace_name.clone().unwrap_or_else(|| c.name.clone());
        let host_workspace = c
            .workspace
            .as_ref()
            .map(PathBuf::from)
            .or_else(|| known_workspaces.get(&workspace_name).cloned());

        let container_cwd = c
            .workspace_name
            .as_deref()
            .map(|w| format!("/workspace/{w}"));

        sessions.push(AiSession {
            tool,
            session_id: c
                .session_id
                .clone()
                .unwrap_or_else(|| format!("container-{}", c.id)),
            custom_title: Some(format!("Live container ({})", c.name)),
            slug: None,
            profile,
            project_dir_encoded: String::new(),
            container_cwd,
            workspace_name,
            host_workspace,
            host_workspace_exists: false,
            git_branch: None,
            summary: Some(format!("{} — {}", tool.display_name(), c.status)),
            first_prompt: None,
            last_prompt: None,
            message_count: 0,
            tokens: TokenUsage::default(),
            started_at: None,
            updated_at: Some(Utc::now()),
            state: SessionState::WaitingForInput,
            state_source: StateSource::Container,
            live_container: Some(c.clone()),
            recent_turns: Vec::new(),
            transcript_path: None,
        });
    }
}

pub(crate) fn push_turn(
    turns: &mut Vec<SessionTurn>,
    role: &str,
    ts: Option<DateTime<Utc>>,
    text: String,
) {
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

pub(crate) fn extract_workspace_name(container_cwd: Option<&str>, encoded_dir: &str) -> String {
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

pub(crate) fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

pub(crate) fn file_mtime_utc(path: &Path) -> Option<DateTime<Utc>> {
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
    use tempfile::TempDir;

    #[test]
    fn synthesizes_live_session_for_unmatched_running_container() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        store.ensure_profile_dirs("work").unwrap();

        let running = vec![RunningContainer {
            id: "deadbeef1234".to_string(),
            name: "keen_hopper".to_string(),
            image: "my-antigravity-image".to_string(),
            status: "Up 2 minutes".to_string(),
            tool: Some("antigravity".to_string()),
            profile: Some("work".to_string()),
            workspace: Some("/Users/dev/ml-lab".to_string()),
            workspace_name: Some("ml-lab".to_string()),
            session_id: None,
            ssh_enabled: None,
            extra_mounts: Vec::new(),
        }];

        let sessions = scan_all_sessions(&store, None, None, &running);
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(s.tool, SessionTool::Antigravity);
        assert!(s.is_live());
        assert_eq!(s.state_source, StateSource::Container);
        assert_eq!(s.profile, "work");
        assert_eq!(s.workspace_name, "ml-lab");
        assert_eq!(
            s.host_workspace.as_deref(),
            Some(Path::new("/Users/dev/ml-lab"))
        );

        // Tool filter excludes it when filtering to Claude
        let claude_only = scan_all_sessions(&store, None, Some(SessionTool::Claude), &running);
        assert!(claude_only.is_empty());
    }

    #[test]
    fn filters_blank_historical_sessions_but_keeps_live_and_titled_sessions() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();

        // 1. Truly blank historical Codex rollout (only session_meta, 0 messages)
        let codex_dir = paths
            .codex_config
            .join("sessions")
            .join("2025")
            .join("09")
            .join("01");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(
            codex_dir.join("rollout-2025-09-01T00-00-00-blank-1.jsonl"),
            "{\"id\":\"blank-1\",\"timestamp\":\"2025-09-01T00:00:00Z\"}\n",
        )
        .unwrap();

        // 2. Non-blank historical Codex rollout
        fs::write(
            codex_dir.join("rollout-2025-09-01T00-01-00-real-1.jsonl"),
            "{\"id\":\"real-1\",\"timestamp\":\"2025-09-01T00:01:00Z\"}\n\
             {\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"Hello Codex\"}]}\n",
        )
        .unwrap();

        // Without running container: blank-1 is filtered out, real-1 remains
        let hist = scan_all_sessions(&store, None, Some(SessionTool::Codex), &[]);
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].session_id, "real-1");

        // With a live container attached to blank-1: blank-1 IS shown because it's live
        let running = vec![RunningContainer {
            id: "112233445566".to_string(),
            name: "fresh_codex".to_string(),
            image: "my-codex-image".to_string(),
            status: "Up 5 seconds".to_string(),
            tool: Some("codex".to_string()),
            profile: Some("default".to_string()),
            workspace: Some("/Users/dev/app".to_string()),
            workspace_name: Some("app".to_string()),
            session_id: Some("blank-1".to_string()),
            ssh_enabled: None,
            extra_mounts: Vec::new(),
        }];
        let with_live = scan_all_sessions(&store, None, Some(SessionTool::Codex), &running);
        assert_eq!(with_live.len(), 2);
        assert!(with_live
            .iter()
            .any(|s| s.session_id == "blank-1" && s.is_live()));
    }

    #[test]
    fn tracks_host_workspace_existence_for_resolved_deleted_and_unresolved_sessions() {
        let tmp = TempDir::new().unwrap();
        let home = crate::config::resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());
        let paths = store.ensure_profile_dirs("default").unwrap();

        let existing_ws = home.join("IdeaProjects").join("ai-cli-in-docker");
        let deleted_ws = home.join("IdeaProjects").join("old-removed");
        fs::create_dir_all(&existing_ws).unwrap();
        store.set_project_profile(&existing_ws, "default").unwrap();
        store.set_project_profile(&deleted_ws, "default").unwrap();

        let codex_dir = paths
            .codex_config
            .join("sessions")
            .join("2026")
            .join("05")
            .join("20");
        fs::create_dir_all(&codex_dir).unwrap();

        // Legacy basename mount pointing to existing dir
        fs::write(
            codex_dir.join("rollout-2026-05-20T00-00-00-legacy-ok.jsonl"),
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"legacy-ok\",\"cwd\":\"/workspace/ai-cli-in-docker\"}}\n\
             {\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Hi\"}}\n",
        )
        .unwrap();

        // Resolved known path whose directory was deleted from disk
        fs::write(
            codex_dir.join("rollout-2026-05-20T00-01-00-deleted-dir.jsonl"),
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"deleted-dir\",\"cwd\":\"/workspace/old-removed\"}}\n\
             {\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Bye\"}}\n",
        )
        .unwrap();

        // Completely unknown directory
        fs::write(
            codex_dir.join("rollout-2026-05-20T00-02-00-unknown-dir.jsonl"),
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"unknown-dir\",\"cwd\":\"/workspace/temp999\"}}\n\
             {\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Who\"}}\n",
        )
        .unwrap();

        let sessions = scan_all_sessions(&store, None, Some(SessionTool::Codex), &[]);
        let by_id = |id: &str| sessions.iter().find(|s| s.session_id == id).unwrap();

        let ok_s = by_id("legacy-ok");
        assert_eq!(ok_s.host_workspace.as_deref(), Some(existing_ws.as_path()));
        assert!(ok_s.host_workspace_exists);
        assert!(!ok_s.has_missing_host_dir());
        assert_eq!(
            ok_s.container_workspace_mount_name().as_deref(),
            Some("ai-cli-in-docker")
        );

        let del_s = by_id("deleted-dir");
        assert_eq!(del_s.host_workspace.as_deref(), Some(deleted_ws.as_path()));
        assert!(!del_s.host_workspace_exists);
        assert!(del_s.has_missing_host_dir());

        let unk_s = by_id("unknown-dir");
        assert!(unk_s.host_workspace.is_none());
        assert!(!unk_s.host_workspace_exists);
        assert!(unk_s.has_missing_host_dir());
    }

    #[test]
    fn correlates_codex_hook_permission_state_and_live_container() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();
        let codex_sessions = paths
            .codex_config
            .join("sessions")
            .join("2026")
            .join("12")
            .join("16");
        fs::create_dir_all(&codex_sessions).unwrap();
        fs::write(
            codex_sessions.join("rollout-2026-12-16T10-00-00-codex-hook-1.jsonl"),
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"codex-hook-1\",\"cwd\":\"/workspace/demo\"}}\n\
             {\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"Run tests\"}}\n",
        )
        .unwrap();

        let status_dir = crate::hooks::status_dir_path(&paths.codex_config);
        fs::create_dir_all(&status_dir).unwrap();
        fs::write(
            status_dir.join("codex-hook-1.json"),
            serde_json::json!({
                "session_id": "codex-hook-1",
                "status": "waiting_permission",
                "event": "PermissionRequest",
                "tool_name": "Bash",
                "hostname": "codexctr1234",
                "updated_at": "2026-12-16T11:00:00Z"
            })
            .to_string(),
        )
        .unwrap();

        let running = vec![RunningContainer {
            id: "codexctr1234".into(),
            name: "ai-codex-demo".into(),
            image: "my-codex-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("codex".into()),
            profile: Some("default".into()),
            workspace: Some("/tmp/demo".into()),
            workspace_name: Some("demo".into()),
            session_id: None,
            ssh_enabled: Some(false),
            extra_mounts: Vec::new(),
        }];

        let sessions = scan_all_sessions(&store, None, None, &running);
        let s = sessions
            .iter()
            .find(|s| s.session_id == "codex-hook-1")
            .expect("expected codex session");
        assert!(s.is_live());
        assert_eq!(s.state_source, StateSource::Hook);
        assert_eq!(
            s.state,
            SessionState::WaitingPermission {
                tool: Some("Bash".into()),
                message: None,
            }
        );
    }

    #[test]
    fn correlates_opencode_hook_permission_state_and_live_container() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();
        let legacy_dir = paths
            .opencode_local
            .join("share")
            .join("opencode")
            .join("storage")
            .join("session")
            .join("proj-1");
        fs::create_dir_all(&legacy_dir).unwrap();
        fs::write(
            legacy_dir.join("ses_oc_1.json"),
            serde_json::json!({
                "id": "ses_oc_1",
                "title": "Fix API auth",
                "directory": "/workspace/demo",
                "time": { "created": 1_760_000_000_000i64, "updated": 1_760_000_100_000i64 }
            })
            .to_string(),
        )
        .unwrap();

        let status_dir = crate::hooks::status_dir_path(&paths.opencode_config);
        fs::create_dir_all(&status_dir).unwrap();
        fs::write(
            status_dir.join("ses_oc_1.json"),
            serde_json::json!({
                "session_id": "ses_oc_1",
                "status": "waiting_permission",
                "event": "PermissionRequest",
                "tool_name": "Question",
                "hostname": "occtr5678",
                "updated_at": "2026-12-16T14:00:00Z"
            })
            .to_string(),
        )
        .unwrap();

        let running = vec![RunningContainer {
            id: "occtr5678".into(),
            name: "ai-opencode-demo".into(),
            image: "my-opencode-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("opencode".into()),
            profile: Some("default".into()),
            workspace: Some("/tmp/demo".into()),
            workspace_name: Some("demo".into()),
            session_id: None,
            ssh_enabled: Some(false),
            extra_mounts: Vec::new(),
        }];

        let sessions = scan_all_sessions(&store, None, None, &running);
        let s = sessions
            .iter()
            .find(|s| s.session_id == "ses_oc_1")
            .expect("expected opencode session");
        assert!(s.is_live());
        assert_eq!(s.state_source, StateSource::Hook);
        assert_eq!(
            s.state,
            SessionState::WaitingPermission {
                tool: Some("Question".into()),
                message: None,
            }
        );
    }

    #[test]
    fn correlates_antigravity_hook_state_and_live_container() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();
        let logs_dir = paths
            .antigravity_config
            .join("antigravity-cli")
            .join("brain")
            .join("conv-agy-1")
            .join(".system_generated")
            .join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        fs::write(
            logs_dir.join("transcript.jsonl"),
            "{\"type\":\"USER_INPUT\",\"userInput\":{\"items\":[{\"text\":\"Check hooks\"}]},\"timestamp\":\"2026-12-16T15:00:00Z\"}\n",
        )
        .unwrap();

        let status_dir = crate::hooks::status_dir_path(&paths.antigravity_config);
        fs::create_dir_all(&status_dir).unwrap();
        fs::write(
            status_dir.join("conv-agy-1.json"),
            serde_json::json!({
                "session_id": "conv-agy-1",
                "status": "waiting_input",
                "event": "Stop",
                "hostname": "agyctr999",
                "updated_at": "2026-12-16T16:00:00Z"
            })
            .to_string(),
        )
        .unwrap();

        let running = vec![RunningContainer {
            id: "agyctr999".into(),
            name: "ai-agy-demo".into(),
            image: "my-antigravity-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("antigravity".into()),
            profile: Some("default".into()),
            workspace: Some("/tmp/demo".into()),
            workspace_name: Some("demo".into()),
            session_id: None,
            ssh_enabled: Some(false),
            extra_mounts: Vec::new(),
        }];

        let sessions = scan_all_sessions(&store, None, None, &running);
        let s = sessions
            .iter()
            .find(|s| s.session_id == "conv-agy-1")
            .expect("expected antigravity session");
        assert!(s.is_live());
        assert_eq!(s.state_source, StateSource::Hook);
        assert_eq!(s.state, SessionState::WaitingForInput);
    }
}
