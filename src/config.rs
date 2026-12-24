use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const DEFAULT_PROFILE: &str = "default";
pub const DEFAULT_MAX_RECENTS: usize = 100;
pub const RECENT_PROJECT_LIMIT_PRESETS: [usize; 5] = [30, 50, 100, 200, 500];
pub const DEFAULT_NOTIFY_COOLDOWN_SECS: u64 = 5;
pub const NOTIFY_COOLDOWN_PRESETS: [u64; 5] = [0, 5, 15, 30, 60];
pub const DEFAULT_NTFY_SERVER_URL: &str = "https://ntfy.sh";
pub const DEFAULT_NTFY_TITLE_PREFIX: &str = "ai-docker";

pub fn next_notify_cooldown(current: u64) -> u64 {
    NOTIFY_COOLDOWN_PRESETS
        .iter()
        .copied()
        .find(|&n| n > current)
        .unwrap_or(NOTIFY_COOLDOWN_PRESETS[0])
}

pub fn prev_notify_cooldown(current: u64) -> u64 {
    NOTIFY_COOLDOWN_PRESETS
        .iter()
        .rev()
        .copied()
        .find(|&n| n < current)
        .unwrap_or(
            *NOTIFY_COOLDOWN_PRESETS
                .last()
                .unwrap_or(&DEFAULT_NOTIFY_COOLDOWN_SECS),
        )
}

fn default_notify_cooldown() -> u64 {
    DEFAULT_NOTIFY_COOLDOWN_SECS
}

fn default_ntfy_server_url() -> String {
    DEFAULT_NTFY_SERVER_URL.to_string()
}

fn default_ntfy_title_prefix() -> String {
    DEFAULT_NTFY_TITLE_PREFIX.to_string()
}

pub fn next_recent_limit(current: usize) -> usize {
    RECENT_PROJECT_LIMIT_PRESETS
        .iter()
        .copied()
        .find(|&n| n > current)
        .unwrap_or(RECENT_PROJECT_LIMIT_PRESETS[0])
}

pub fn prev_recent_limit(current: usize) -> usize {
    RECENT_PROJECT_LIMIT_PRESETS
        .iter()
        .rev()
        .copied()
        .find(|&n| n < current)
        .unwrap_or(
            *RECENT_PROJECT_LIMIT_PRESETS
                .last()
                .unwrap_or(&DEFAULT_MAX_RECENTS),
        )
}

fn default_true() -> bool {
    true
}

fn default_max_recents() -> usize {
    DEFAULT_MAX_RECENTS
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuitBehavior {
    #[default]
    StopAndSave,
    KeepRunning,
    StopNoSave,
}

impl QuitBehavior {
    pub const ALL: [Self; 3] = [Self::StopAndSave, Self::KeepRunning, Self::StopNoSave];

    pub fn next(self) -> Self {
        match self {
            Self::StopAndSave => Self::KeepRunning,
            Self::KeepRunning => Self::StopNoSave,
            Self::StopNoSave => Self::StopAndSave,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::StopAndSave => Self::StopNoSave,
            Self::KeepRunning => Self::StopAndSave,
            Self::StopNoSave => Self::KeepRunning,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::StopAndSave => "Stop & Save",
            Self::KeepRunning => "Keep Running",
            Self::StopNoSave => "Stop (No Restore)",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::StopAndSave => {
                "Save live sessions to disk, stop containers, and restore on next launch"
            }
            Self::KeepRunning => {
                "Exit immediately leaving all AI containers running in the background"
            }
            Self::StopNoSave => {
                "Stop all running AI containers on exit without saving a restore snapshot"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStartMode {
    #[default]
    New,
    ContinueRecent,
}

impl SessionStartMode {
    pub const ALL: [Self; 2] = [Self::New, Self::ContinueRecent];

    pub fn toggle(self) -> Self {
        match self {
            Self::New => Self::ContinueRecent,
            Self::ContinueRecent => Self::New,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::New => "New Session",
            Self::ContinueRecent => "Continue Most Recent",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::New => "Start a fresh session on Tab 1 launch (use Tab 2 to resume saved ones)",
            Self::ContinueRecent => {
                "Continue the workspace's latest conversation (--continue / --last)"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TerminalRefreshMode {
    Fast,
    #[default]
    Balanced,
    LowCpu,
    Paused,
}

impl TerminalRefreshMode {
    pub const ALL: [Self; 4] = [Self::Fast, Self::Balanced, Self::LowCpu, Self::Paused];

    pub fn next(self) -> Self {
        match self {
            Self::Fast => Self::Balanced,
            Self::Balanced => Self::LowCpu,
            Self::LowCpu => Self::Paused,
            Self::Paused => Self::Fast,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Fast => Self::Paused,
            Self::Balanced => Self::Fast,
            Self::LowCpu => Self::Balanced,
            Self::Paused => Self::LowCpu,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Balanced => "Balanced",
            Self::LowCpu => "Low CPU",
            Self::Paused => "Paused",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Fast => "Full Docker + session sync every 1.5s even while working in Tab 4",
            Self::Balanced => "Default: hook badges every 2s via mtime, Docker sync every 10s",
            Self::LowCpu => {
                "Minimal overhead in Tab 4: hook badges every 5s, Docker sync every 30s"
            }
            Self::Paused => "Freeze background sync while in Tab 4 (auto-refreshes when leaving)",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum NotifyFocusPolicy {
    #[default]
    Always,
    Smart,
    BackgroundOnly,
}

impl NotifyFocusPolicy {
    pub const ALL: [Self; 3] = [Self::Always, Self::Smart, Self::BackgroundOnly];

    pub fn next(self) -> Self {
        match self {
            Self::Always => Self::Smart,
            Self::Smart => Self::BackgroundOnly,
            Self::BackgroundOnly => Self::Always,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Always => Self::BackgroundOnly,
            Self::Smart => Self::Always,
            Self::BackgroundOnly => Self::Smart,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Always => "Always",
            Self::Smart => "Smart",
            Self::BackgroundOnly => "Background",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Always => "Notify for all sessions including active Tab 4 (great for ntfy push)",
            Self::Smart => "Always notify on PERM!; Ready only when session is in background",
            Self::BackgroundOnly => {
                "Skip notifications for whichever session is currently open in Tab 4"
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct NotificationOptions {
    #[serde(default)]
    pub channel_os_desktop: bool,
    #[serde(default)]
    pub channel_terminal_osc: bool,
    #[serde(default)]
    pub channel_terminal_bell: bool,
    #[serde(default)]
    pub channel_ntfy: bool,

    #[serde(default = "default_true")]
    pub notify_on_permission: bool,
    #[serde(default = "default_true")]
    pub notify_on_ready: bool,

    #[serde(default)]
    pub focus_policy: NotifyFocusPolicy,
    #[serde(default = "default_true")]
    pub sound_enabled: bool,
    #[serde(default = "default_notify_cooldown")]
    pub cooldown_secs: u64,

    #[serde(default = "default_ntfy_server_url")]
    pub ntfy_server_url: String,
    #[serde(default)]
    pub ntfy_topic: String,
    #[serde(default = "default_ntfy_title_prefix")]
    pub ntfy_title_prefix: String,
    #[serde(default)]
    pub ntfy_token: String,
}

impl Default for NotificationOptions {
    fn default() -> Self {
        Self {
            channel_os_desktop: false,
            channel_terminal_osc: false,
            channel_terminal_bell: false,
            channel_ntfy: false,
            notify_on_permission: true,
            notify_on_ready: true,
            focus_policy: NotifyFocusPolicy::Always,
            sound_enabled: true,
            cooldown_secs: DEFAULT_NOTIFY_COOLDOWN_SECS,
            ntfy_server_url: default_ntfy_server_url(),
            ntfy_topic: String::new(),
            ntfy_title_prefix: default_ntfy_title_prefix(),
            ntfy_token: String::new(),
        }
    }
}

impl NotificationOptions {
    pub fn any_channel_enabled(&self) -> bool {
        self.channel_os_desktop
            || self.channel_terminal_osc
            || self.channel_terminal_bell
            || self.channel_ntfy
    }

    pub fn active_channels_summary(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.channel_os_desktop {
            parts.push("OS".to_string());
        }
        if self.channel_terminal_osc {
            parts.push("OSC".to_string());
        }
        if self.channel_terminal_bell {
            parts.push("Bell".to_string());
        }
        if self.channel_ntfy {
            let topic = self.ntfy_topic.trim().trim_start_matches('/');
            if topic.is_empty() {
                parts.push("ntfy (no topic!)".to_string());
            } else {
                parts.push(format!("ntfy ({topic})"));
            }
        }
        if parts.is_empty() {
            "Off".to_string()
        } else {
            parts.join(" + ")
        }
    }

    pub fn effective_ntfy_token(&self) -> Option<String> {
        let trimmed = self.ntfy_token.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
        env::var("AI_DOCKER_NTFY_TOKEN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    }

    pub fn ntfy_post_url(&self) -> Option<String> {
        let topic = self.ntfy_topic.trim().trim_start_matches('/');
        if topic.is_empty() {
            return None;
        }
        let server_raw = self.ntfy_server_url.trim().trim_end_matches('/');
        let server = if server_raw.is_empty() {
            DEFAULT_NTFY_SERVER_URL
        } else {
            server_raw
        };
        if !(server.starts_with("https://") || server.starts_with("http://")) {
            return None;
        }
        Some(format!("{server}/{topic}"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppOptions {
    /// Action taken immediately when quitting ai-docker from Manager tabs.
    #[serde(default)]
    pub quit_behavior: QuitBehavior,
    /// Default launch mode on Tab 1 when no explicit session ID is resumed.
    #[serde(default)]
    pub launch_session_mode: SessionStartMode,
    /// Automatically relaunch saved suspended sessions on startup.
    #[serde(default = "default_true")]
    pub auto_restore_on_launch: bool,
    /// Re-open restored containers inside Tab 4 embedded terminals.
    #[serde(default = "default_true")]
    pub reopen_terminals_on_restore: bool,
    /// Maximum number of recent project entries retained and listed per profile.
    #[serde(default = "default_max_recents")]
    pub max_recents: usize,
    /// Background Docker + session refresh policy while viewing Tab 4 (Terminal).
    #[serde(default)]
    pub terminal_refresh_mode: TerminalRefreshMode,
    /// Local desktop, terminal escape/bell, and ntfy.sh notification settings.
    #[serde(default)]
    pub notifications: NotificationOptions,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            quit_behavior: QuitBehavior::StopAndSave,
            launch_session_mode: SessionStartMode::New,
            auto_restore_on_launch: true,
            reopen_terminals_on_restore: true,
            max_recents: DEFAULT_MAX_RECENTS,
            terminal_refresh_mode: TerminalRefreshMode::Balanced,
            notifications: NotificationOptions::default(),
        }
    }
}

/// An extra host directory bind-mounted alongside a primary workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtraMount {
    pub host_path: PathBuf,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SuspendedSession {
    pub container_id: String,
    pub container_name: String,
    pub tool_id: String,
    pub profile: String,
    pub workspace: PathBuf,
    pub workspace_name: String,
    pub container_workspace_name: Option<String>,
    pub session_id: Option<String>,
    pub session_name: Option<String>,
    pub ssh_agent_enabled: bool,
    #[serde(default)]
    pub extra_mounts: Vec<ExtraMount>,
    pub was_attached_in_terminal: bool,
    pub was_active_terminal: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SuspendedSnapshot {
    pub saved_at_epoch: u64,
    pub sessions: Vec<SuspendedSession>,
}

#[derive(Debug, Clone)]
pub struct ProfilePaths {
    pub codex_config: PathBuf,
    pub antigravity_config: PathBuf,
    pub claude_config: PathBuf,
    pub opencode_dir: PathBuf,
    pub opencode_local: PathBuf,
    pub opencode_config: PathBuf,
    pub gh_config: PathBuf,
    pub recents_file: PathBuf,
}

#[derive(Debug, Clone)]
pub struct RecentProject {
    pub path: PathBuf,
    pub profile: String,
    pub last_used: u64,
    pub last_tool: Option<String>,
    pub ssh_agent_enabled: bool,
    pub extra_mounts: Vec<ExtraMount>,
}

#[derive(Debug, Clone)]
pub struct ProfileStore {
    pub home_dir: PathBuf,
    pub env_profile_override: Option<String>,
    pub env_ssh_override: Option<bool>,
    pub env_max_recents_override: Option<usize>,
    pub max_recents: usize,
}

impl ProfileStore {
    pub fn from_env() -> Result<Self> {
        let home_dir = env::var_os("AI_DOCKER_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::home_dir)
            .or_else(|| {
                env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| {
                env::var_os("USERPROFILE")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .context("Could not determine home directory")?;
        let home_dir = resolve_path(&home_dir);

        let env_profile_override = env::var("AI_DOCKER_PROFILE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());

        let env_ssh_override = env::var("AI_DOCKER_ENABLE_SSH_AGENT").ok().and_then(|v| {
            match v.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" => Some(true),
                "0" | "false" | "no" => Some(false),
                _ => None,
            }
        });

        let env_max_recents_override = env::var("AI_DOCKER_MAX_RECENTS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n > 0);

        let mut store = Self {
            home_dir,
            env_profile_override,
            env_ssh_override,
            env_max_recents_override,
            max_recents: env_max_recents_override.unwrap_or(DEFAULT_MAX_RECENTS),
        };
        store.max_recents = store.effective_max_recents(store.load_options().max_recents);
        Ok(store)
    }

    #[cfg(test)]
    pub fn with_home(home_dir: PathBuf) -> Self {
        Self {
            home_dir: resolve_path(&home_dir),
            env_profile_override: None,
            env_ssh_override: None,
            env_max_recents_override: None,
            max_recents: DEFAULT_MAX_RECENTS,
        }
    }

    pub fn effective_max_recents(&self, configured: usize) -> usize {
        self.env_max_recents_override
            .unwrap_or_else(|| configured.max(1))
    }

    pub fn profiles_root(&self) -> PathBuf {
        self.home_dir.join(".ai-docker-profiles")
    }

    pub fn active_profile_file(&self) -> PathBuf {
        self.home_dir.join(".ai-docker-active-profile")
    }

    pub fn project_profiles_file(&self) -> PathBuf {
        self.profiles_root().join("project-profiles")
    }

    pub fn project_last_tool_file(&self) -> PathBuf {
        self.profiles_root().join("project-last-tool")
    }

    pub fn project_last_used_file(&self) -> PathBuf {
        self.profiles_root().join("project-last-used")
    }

    pub fn project_ssh_settings_file(&self) -> PathBuf {
        self.profiles_root().join("project-ssh-settings")
    }

    pub fn project_extra_mounts_file(&self) -> PathBuf {
        self.profiles_root().join("project-extra-mounts.json")
    }

    pub fn repo_dir_file(&self) -> PathBuf {
        self.profiles_root().join("repo-dir")
    }

    pub fn options_file(&self) -> PathBuf {
        self.profiles_root().join("options.json")
    }

    pub fn suspended_sessions_file(&self) -> PathBuf {
        self.profiles_root().join("suspended-sessions.json")
    }

    pub fn load_options(&self) -> AppOptions {
        let Ok(content) = fs::read_to_string(self.options_file()) else {
            return AppOptions::default();
        };
        let mut opts: AppOptions = serde_json::from_str(&content).unwrap_or_default();
        if opts.max_recents == 0 {
            opts.max_recents = DEFAULT_MAX_RECENTS;
        }
        if let Ok(raw) = serde_json::from_str::<serde_json::Value>(&content) {
            if raw.get("quit_behavior").is_none()
                && raw.get("suspend_on_quit").and_then(|v| v.as_bool()) == Some(false)
            {
                opts.quit_behavior = QuitBehavior::KeepRunning;
            }
        }
        opts
    }

    pub fn save_options(&self, opts: &AppOptions) -> Result<()> {
        let json = serde_json::to_string_pretty(opts)?;
        write_str_atomic(&self.options_file(), &format!("{json}\n"))
    }

    pub fn load_suspended_snapshot(&self) -> Option<SuspendedSnapshot> {
        let content = fs::read_to_string(self.suspended_sessions_file()).ok()?;
        let snap: SuspendedSnapshot = serde_json::from_str(&content).ok()?;
        if snap.sessions.is_empty() {
            return None;
        }
        Some(snap)
    }

    pub fn save_suspended_snapshot(&self, snap: &SuspendedSnapshot) -> Result<()> {
        if snap.sessions.is_empty() {
            return self.clear_suspended_snapshot();
        }
        let json = serde_json::to_string_pretty(snap)?;
        write_str_atomic(&self.suspended_sessions_file(), &format!("{json}\n"))
    }

    pub fn clear_suspended_snapshot(&self) -> Result<()> {
        let path = self.suspended_sessions_file();
        if path.exists() {
            fs::remove_file(&path)
                .with_context(|| format!("Failed to remove {}", path.display()))?;
        }
        Ok(())
    }

    pub fn get_saved_repo_dir(&self) -> Option<PathBuf> {
        let content = fs::read_to_string(self.repo_dir_file()).ok()?;
        let trimmed = content.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(PathBuf::from(trimmed))
    }

    pub fn set_saved_repo_dir(&self, dir: &Path) -> Result<()> {
        let resolved = resolve_path(dir);
        let path = self.repo_dir_file();
        write_lines_atomic(&path, &[path_to_key(&resolved)])
    }

    pub fn profile_paths(&self, profile: &str) -> ProfilePaths {
        let profile_name = if profile.trim().is_empty() {
            DEFAULT_PROFILE.to_string()
        } else {
            profile.trim().to_string()
        };
        let profile_dir = self.profiles_root().join(&profile_name);
        let opencode_dir = profile_dir.join("opencode-docker");
        ProfilePaths {
            codex_config: profile_dir.join("codex-docker-config"),
            antigravity_config: profile_dir.join("antigravity-cli-docker-config"),
            claude_config: profile_dir.join("claude-docker-config"),
            opencode_local: opencode_dir.join("local"),
            opencode_config: opencode_dir.join("config"),
            opencode_dir,
            gh_config: profile_dir.join("gh-docker-config"),
            recents_file: profile_dir.join("ai-docker-recents"),
        }
    }

    pub fn ensure_profile_dirs(&self, profile: &str) -> Result<ProfilePaths> {
        let paths = self.profile_paths(profile);
        for dir in [
            &paths.codex_config,
            &paths.antigravity_config,
            &paths.claude_config,
            &paths.opencode_dir,
        ] {
            fs::create_dir_all(dir)
                .with_context(|| format!("Failed to create config dir {}", dir.display()))?;
            let env_file = dir.join("docker-env.env");
            if !env_file.exists() {
                fs::File::create(&env_file)
                    .with_context(|| format!("Failed to create {}", env_file.display()))?;
            }
        }
        migrate_legacy_claude_json(&paths.claude_config)?;
        fs::create_dir_all(&paths.gh_config)?;
        fs::create_dir_all(&paths.opencode_local)?;
        fs::create_dir_all(&paths.opencode_config)?;
        Ok(paths)
    }

    pub fn list_profiles(&self) -> Vec<String> {
        let mut profiles = vec![DEFAULT_PROFILE.to_string()];
        let root = self.profiles_root();
        if let Ok(entries) = fs::read_dir(&root) {
            let mut extra = Vec::new();
            for entry in entries.flatten() {
                if let Ok(ft) = entry.file_type() {
                    if ft.is_dir() {
                        if let Some(name) = entry.file_name().to_str() {
                            if name != DEFAULT_PROFILE && is_valid_profile_name(name) {
                                extra.push(name.to_string());
                            }
                        }
                    }
                }
            }
            extra.sort();
            profiles.extend(extra);
        }
        profiles
    }

    pub fn resolve_active_profile(&self, workspace: &Path) -> String {
        if let Some(override_profile) = &self.env_profile_override {
            return override_profile.clone();
        }
        if let Some(mapped) = self.get_project_profile(workspace) {
            return mapped;
        }
        if let Ok(content) = fs::read_to_string(self.active_profile_file()) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        DEFAULT_PROFILE.to_string()
    }

    pub fn set_active_profile(&self, profile: &str, workspace: Option<&Path>) -> Result<()> {
        if !is_valid_profile_name(profile) {
            bail!("Invalid profile name '{profile}'. Only alphanumeric, dashes, and underscores are allowed.");
        }
        self.ensure_profile_dirs(profile)?;
        fs::write(self.active_profile_file(), format!("{profile}\n"))?;
        if let Some(ws) = workspace {
            let resolved = resolve_path(ws);
            if resolved != self.home_dir {
                self.set_project_profile(&resolved, profile)?;
                self.update_recents(profile, &resolved)?;
            }
        }
        Ok(())
    }

    pub fn get_project_profile(&self, workspace: &Path) -> Option<String> {
        let resolved = path_to_key(&resolve_path(workspace));
        read_kv_map(&self.project_profiles_file()).remove(&resolved)
    }

    pub fn set_project_profile(&self, workspace: &Path, profile: &str) -> Result<()> {
        let resolved = path_to_key(&resolve_path(workspace));
        upsert_kv_map(&self.project_profiles_file(), &resolved, profile)
    }

    pub fn get_project_last_tool(&self, workspace: &Path) -> Option<String> {
        let resolved = path_to_key(&resolve_path(workspace));
        read_kv_map(&self.project_last_tool_file()).remove(&resolved)
    }

    pub fn set_project_last_tool(&self, workspace: &Path, tool_id: &str) -> Result<()> {
        let resolved = path_to_key(&resolve_path(workspace));
        upsert_kv_map(&self.project_last_tool_file(), &resolved, tool_id)
    }

    pub fn set_project_last_used(&self, workspace: &Path, timestamp: u64) -> Result<()> {
        let resolved = path_to_key(&resolve_path(workspace));
        upsert_kv_map(
            &self.project_last_used_file(),
            &resolved,
            &timestamp.to_string(),
        )
    }

    pub fn get_project_ssh_agent(&self, workspace: &Path) -> bool {
        let resolved = path_to_key(&resolve_path(workspace));
        let path = self.project_ssh_settings_file();
        let Ok(content) = fs::read_to_string(&path) else {
            return false;
        };
        for raw in content.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.rsplit_once(":ssh_mount:") {
                if k == resolved {
                    return v.trim() == "1";
                }
            } else if let Some((k, v)) = line.rsplit_once(':') {
                if k == resolved {
                    return v.trim() == "1" || v.trim() == "ssh_mount:1";
                }
            }
        }
        false
    }

    pub fn set_project_ssh_agent(&self, workspace: &Path, enabled: bool) -> Result<()> {
        let resolved = path_to_key(&resolve_path(workspace));
        let path = self.project_ssh_settings_file();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let val = if enabled { "1" } else { "0" };
        let mut lines = Vec::new();
        let mut found = false;

        if let Ok(content) = fs::read_to_string(&path) {
            for raw in content.lines() {
                let line = raw.trim_end_matches('\r');
                if line.is_empty() {
                    continue;
                }
                let key_match = line
                    .rsplit_once(":ssh_mount:")
                    .map(|(k, _)| k == resolved)
                    .or_else(|| line.rsplit_once(':').map(|(k, _)| k == resolved))
                    .unwrap_or(false);
                if key_match {
                    lines.push(format!("{resolved}:ssh_mount:{val}"));
                    found = true;
                } else {
                    lines.push(line.to_string());
                }
            }
        }
        if !found {
            lines.push(format!("{resolved}:ssh_mount:{val}"));
        }
        write_lines_atomic(&path, &lines)
    }

    pub fn should_mount_ssh_agent(&self, workspace: &Path) -> bool {
        if let Some(override_val) = self.env_ssh_override {
            return override_val;
        }
        self.get_project_ssh_agent(workspace)
    }

    pub fn all_project_extra_mounts(&self) -> HashMap<String, Vec<ExtraMount>> {
        let Ok(content) = fs::read_to_string(self.project_extra_mounts_file()) else {
            return HashMap::new();
        };
        serde_json::from_str::<HashMap<String, Vec<ExtraMount>>>(&content).unwrap_or_default()
    }

    pub fn get_project_extra_mounts(&self, workspace: &Path) -> Vec<ExtraMount> {
        let resolved_ws = resolve_path(workspace);
        let key = path_to_key(&resolved_ws);
        let map = self.all_project_extra_mounts();
        let Some(raw) = map.get(&key) else {
            return Vec::new();
        };
        normalize_extra_mounts(&resolved_ws, raw)
    }

    pub fn set_project_extra_mounts(&self, workspace: &Path, mounts: &[ExtraMount]) -> Result<()> {
        let resolved_ws = resolve_path(workspace);
        let key = path_to_key(&resolved_ws);
        let cleaned = normalize_extra_mounts(&resolved_ws, mounts);
        let mut map = self.all_project_extra_mounts();
        if cleaned.is_empty() {
            map.remove(&key);
        } else {
            map.insert(key, cleaned);
        }
        let json = serde_json::to_string_pretty(&map)?;
        write_str_atomic(&self.project_extra_mounts_file(), &format!("{json}\n"))
    }

    pub fn known_workspace_map(&self) -> HashMap<String, PathBuf> {
        let mut raw_paths: Vec<PathBuf> = Vec::new();
        for profile in self.list_profiles() {
            let paths = self.profile_paths(&profile);
            if let Ok(content) = fs::read_to_string(&paths.recents_file) {
                for line in content.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        raw_paths.push(PathBuf::from(trimmed));
                    }
                }
            }
        }
        if let Ok(content) = fs::read_to_string(self.home_dir.join(".ai-docker-recents")) {
            for line in content.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    raw_paths.push(PathBuf::from(trimmed));
                }
            }
        }
        for key in read_kv_map(&self.project_profiles_file()).into_keys() {
            raw_paths.push(PathBuf::from(key));
        }
        for key in read_kv_map(&self.project_last_used_file()).into_keys() {
            raw_paths.push(PathBuf::from(key));
        }
        for key in read_kv_map(&self.project_last_tool_file()).into_keys() {
            raw_paths.push(PathBuf::from(key));
        }
        for key in read_ssh_setting_keys(&self.project_ssh_settings_file()) {
            raw_paths.push(PathBuf::from(key));
        }
        for key in self.all_project_extra_mounts().into_keys() {
            raw_paths.push(PathBuf::from(key));
        }

        // Deduplicate paths (canonicalizing existing ones) while preserving discovery order.
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();
        let mut unique_paths: Vec<PathBuf> = Vec::new();
        for p in raw_paths {
            let resolved = resolve_path(&p);
            if seen_paths.insert(resolved.clone()) {
                unique_paths.push(resolved);
            }
        }

        // Tier 1: exact unique_workspace_name mapping (post-7b99b7b /workspace/<rel-with-dashes>).
        let mut map: HashMap<String, PathBuf> = HashMap::new();
        let mut by_basename: HashMap<String, Vec<PathBuf>> = HashMap::new();

        for p in unique_paths {
            let unique_name = self.unique_workspace_name(&p);
            match map.get(&unique_name) {
                None => {
                    map.insert(unique_name, p.clone());
                }
                Some(existing) if !existing.is_dir() && p.is_dir() => {
                    map.insert(unique_name, p.clone());
                }
                _ => {}
            }

            if let Some(base) = p.file_name().and_then(|n| n.to_str()) {
                if !base.is_empty() {
                    by_basename.entry(base.to_string()).or_default().push(p);
                }
            }
        }

        // Tier 2: unambiguous basename fallback for legacy pre-7b99b7b /workspace/<basename> mounts.
        for (basename, candidates) in by_basename {
            if map.contains_key(&basename) {
                continue;
            }
            if candidates.len() == 1 {
                map.insert(basename, candidates.into_iter().next().unwrap());
            } else {
                let existing: Vec<PathBuf> =
                    candidates.into_iter().filter(|p| p.is_dir()).collect();
                if existing.len() == 1 {
                    map.insert(basename, existing.into_iter().next().unwrap());
                }
            }
        }

        map
    }

    pub fn list_recents(&self, profile: &str) -> Vec<RecentProject> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        let paths = self.profile_paths(profile);

        if let Ok(content) = fs::read_to_string(&paths.recents_file) {
            for line in content.lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let p = PathBuf::from(trimmed);
                    if p.is_dir() {
                        candidates.push(resolve_path(&p));
                    }
                }
            }
        }

        let profile_map = read_kv_map(&self.project_profiles_file());
        let last_used_map = read_kv_map(&self.project_last_used_file());
        let last_tool_map = read_kv_map(&self.project_last_tool_file());
        let extra_mounts_map = self.all_project_extra_mounts();

        for key in profile_map.keys() {
            let p = PathBuf::from(key);
            if p.is_dir() {
                candidates.push(resolve_path(&p));
            }
        }

        let mut seen = HashSet::new();
        let mut projects = Vec::new();
        for p in candidates {
            let key = path_to_key(&p);
            if seen.insert(key.clone()) {
                let mapped_profile = profile_map
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| DEFAULT_PROFILE.to_string());
                let last_used = last_used_map
                    .get(&key)
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0);
                let last_tool = last_tool_map.get(&key).cloned();
                let ssh_agent_enabled = self.get_project_ssh_agent(&p);
                let extra_mounts = extra_mounts_map
                    .get(&key)
                    .map(|raw| normalize_extra_mounts(&p, raw))
                    .unwrap_or_default();
                projects.push(RecentProject {
                    path: p,
                    profile: mapped_profile,
                    last_used,
                    last_tool,
                    ssh_agent_enabled,
                    extra_mounts,
                });
            }
        }

        projects.sort_by_key(|a| std::cmp::Reverse(a.last_used));
        projects.truncate(self.max_recents);
        projects
    }

    pub fn update_recents(&self, profile: &str, workspace: &Path) -> Result<()> {
        let resolved = resolve_path(workspace);
        if resolved.is_dir() {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            self.set_project_last_used(&resolved, now)?;
        }

        let paths = self.ensure_profile_dirs(profile)?;
        let mut ordered = self.list_recents(profile);
        if resolved.is_dir() && !ordered.iter().any(|p| p.path == resolved) {
            ordered.insert(
                0,
                RecentProject {
                    path: resolved,
                    profile: profile.to_string(),
                    last_used: u64::MAX,
                    last_tool: None,
                    ssh_agent_enabled: false,
                    extra_mounts: Vec::new(),
                },
            );
            ordered.truncate(self.max_recents);
        }

        let lines: Vec<String> = ordered.into_iter().map(|p| path_to_key(&p.path)).collect();
        write_lines_atomic(&paths.recents_file, &lines)
    }

    /// Matches `_ai_docker_get_unique_workspace_name` from the legacy `shell_flavour` scripts.
    pub fn unique_workspace_name(&self, workspace: &Path) -> String {
        let resolved = resolve_path(workspace);
        let resolved_str = path_to_key(&resolved);
        let home_str = path_to_key(&self.home_dir);

        let rel = if resolved_str == home_str {
            "home".to_string()
        } else if let Some(stripped) = resolved_str
            .strip_prefix(&format!("{home_str}/"))
            .or_else(|| resolved_str.strip_prefix(&format!("{home_str}\\")))
        {
            stripped.to_string()
        } else {
            resolved_str
                .trim_start_matches('/')
                .trim_start_matches('\\')
                .replace(':', "")
        };

        let sanitized = rel.replace(['/', '\\'], "-");
        if sanitized.is_empty() {
            "workspace".to_string()
        } else {
            sanitized
        }
    }

    pub fn format_display_path(&self, path: &Path) -> String {
        let normalized = strip_windows_verbatim_prefix(path.to_path_buf());
        if normalized == self.home_dir {
            return "~".to_string();
        }
        if let Ok(rel) = normalized.strip_prefix(&self.home_dir) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            return format!("~/{rel_str}");
        }
        normalized.display().to_string()
    }

    pub fn sync_gitconfig(&self, target_dir: &Path) {
        let _ = fs::create_dir_all(target_dir);
        let gitconfig = self.home_dir.join(".gitconfig");
        if gitconfig.is_file() {
            let _ = fs::copy(&gitconfig, target_dir.join(".gitconfig"));
        }
        let xdg_gitconfig = self.home_dir.join(".config").join("git").join("config");
        if xdg_gitconfig.is_file() {
            let _ = fs::copy(&xdg_gitconfig, target_dir.join(".gitconfig_xdg"));
        }
    }

    pub fn sync_ghconfig(&self, target_dir: &Path) {
        let _ = fs::create_dir_all(target_dir);
        let host_gh = self.home_dir.join(".config").join("gh");
        if host_gh.is_dir()
            && !target_dir.join("hosts.yml").exists()
            && !target_dir.join("config.yml").exists()
        {
            if let Ok(entries) = fs::read_dir(&host_gh) {
                for entry in entries.flatten() {
                    let src = entry.path();
                    if src.is_file() {
                        let dst = target_dir.join(entry.file_name());
                        let _ = fs::copy(&src, &dst);
                    }
                }
            }
        }
    }
}

pub fn is_valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn resolve_path(path: &Path) -> PathBuf {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    strip_windows_verbatim_prefix(resolved)
}

#[cfg(windows)]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

pub fn path_to_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Normalizes and deduplicates extra mounts relative to `primary_workspace`,
/// enforcing the invariant that the primary workspace itself is never stored as an extra mount.
pub fn normalize_extra_mounts(primary_workspace: &Path, mounts: &[ExtraMount]) -> Vec<ExtraMount> {
    let resolved_primary = resolve_path(primary_workspace);
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::with_capacity(mounts.len());
    for m in mounts {
        if m.host_path.as_os_str().is_empty() {
            continue;
        }
        let resolved = resolve_path(&m.host_path);
        if resolved == resolved_primary {
            continue;
        }
        if seen.insert(resolved.clone()) {
            out.push(ExtraMount {
                host_path: resolved,
                read_only: m.read_only,
            });
        }
    }
    out
}

fn read_ssh_setting_keys(path: &Path) -> Vec<String> {
    let mut keys = Vec::new();
    let Ok(content) = fs::read_to_string(path) else {
        return keys;
    };
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, _)) = line.rsplit_once(":ssh_mount:") {
            if !k.is_empty() {
                keys.push(k.to_string());
            }
        } else if let Some((k, _)) = line.rsplit_once(':') {
            if !k.is_empty() {
                keys.push(k.to_string());
            }
        }
    }
    keys
}

fn read_kv_map(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(content) = fs::read_to_string(path) else {
        return map;
    };
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.rsplit_once(':') {
            if !k.is_empty() && !v.is_empty() {
                map.insert(k.to_string(), v.to_string());
            }
        }
    }
    map
}

fn upsert_kv_map(path: &Path, key: &str, value: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut lines = Vec::new();
    let mut found = false;

    if let Ok(content) = fs::read_to_string(path) {
        for raw in content.lines() {
            let line = raw.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            if let Some((k, _)) = line.rsplit_once(':') {
                if k == key {
                    if !value.is_empty() {
                        lines.push(format!("{key}:{value}"));
                    }
                    found = true;
                    continue;
                }
            }
            lines.push(line.to_string());
        }
    }
    if !found && !value.is_empty() {
        lines.push(format!("{key}:{value}"));
    }
    write_lines_atomic(path, &lines)
}

fn file_has_non_whitespace_bytes(path: &Path) -> Result<bool> {
    let bytes = fs::read(path).with_context(|| format!("Failed to read {}", path.display()))?;
    Ok(bytes.iter().any(|b| !b.is_ascii_whitespace()))
}

/// Migrates legacy `claude-docker-config/claude.json` (used with the old `/root/.claude.json`
/// symlink) to `claude-docker-config/.claude.json`, which Claude Code reads and writes atomically
/// directly inside the bind mount when `CLAUDE_CONFIG_DIR=/root/.claude` is set.
/// Empty legacy placeholders are removed; existing non-empty `.claude.json` files are untouched.
fn migrate_legacy_claude_json(claude_config_dir: &Path) -> Result<()> {
    let legacy = claude_config_dir.join("claude.json");
    if !legacy.is_file() {
        return Ok(());
    }

    if !file_has_non_whitespace_bytes(&legacy)? {
        fs::remove_file(&legacy)
            .with_context(|| format!("Failed to remove empty {}", legacy.display()))?;
        return Ok(());
    }

    let target = claude_config_dir.join(".claude.json");
    if target.exists() {
        if !target.is_file() || file_has_non_whitespace_bytes(&target)? {
            return Ok(());
        }
        // Remove empty placeholder target first so `fs::rename` succeeds on Windows too.
        fs::remove_file(&target)
            .with_context(|| format!("Failed to remove empty {}", target.display()))?;
    }

    fs::rename(&legacy, &target).with_context(|| {
        format!(
            "Failed to migrate {} to {}",
            legacy.display(),
            target.display()
        )
    })
}

fn write_str_atomic(path: &Path, body: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, body)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn write_lines_atomic(path: &Path, lines: &[String]) -> Result<()> {
    let mut body = lines.join("\n");
    if !body.is_empty() {
        body.push('\n');
    }
    write_str_atomic(path, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn profile_and_ssh_roundtrip_works() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let project = tmp.path().join("IdeaProjects").join("demo-app");
        fs::create_dir_all(&project).unwrap();

        assert_eq!(store.resolve_active_profile(&project), "default");
        store.set_active_profile("work", Some(&project)).unwrap();
        assert_eq!(store.resolve_active_profile(&project), "work");
        assert!(store.list_profiles().contains(&"work".to_string()));

        assert!(!store.should_mount_ssh_agent(&project));
        store.set_project_ssh_agent(&project, true).unwrap();
        assert!(store.should_mount_ssh_agent(&project));
        store.set_project_ssh_agent(&project, false).unwrap();
        assert!(!store.should_mount_ssh_agent(&project));
    }

    #[test]
    fn windows_colon_paths_parse_correctly() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let map_file = store.project_profiles_file();
        fs::create_dir_all(map_file.parent().unwrap()).unwrap();
        fs::write(&map_file, "C:\\Users\\alice\\repo:work\n").unwrap();

        let map = read_kv_map(&map_file);
        assert_eq!(
            map.get("C:\\Users\\alice\\repo").map(String::as_str),
            Some("work")
        );
    }

    #[test]
    fn unique_workspace_name_matches_bash_convention() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());
        let proj = home.join("IdeaProjects").join("ai-cli-in-docker");
        fs::create_dir_all(&proj).unwrap();

        assert_eq!(store.unique_workspace_name(&home), "home");
        assert_eq!(
            store.unique_workspace_name(&proj),
            "IdeaProjects-ai-cli-in-docker"
        );
    }

    #[test]
    fn known_workspace_map_resolves_legacy_basename_and_extra_metadata_files() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());
        store.ensure_profile_dirs("default").unwrap();

        let proj_a = home.join("IdeaProjects").join("ai-cli-in-docker");
        let proj_b = home.join("Work").join("mikrotik-traffic-counter");
        let proj_c = home.join("Lab").join("ssh-only-repo");
        fs::create_dir_all(&proj_a).unwrap();
        fs::create_dir_all(&proj_b).unwrap();
        fs::create_dir_all(&proj_c).unwrap();

        store.set_project_profile(&proj_a, "default").unwrap();
        store.set_project_last_used(&proj_b, 1700000000).unwrap();
        store.set_project_ssh_agent(&proj_c, true).unwrap();

        let map = store.known_workspace_map();
        // Exact unique workspace names
        assert_eq!(
            map.get("IdeaProjects-ai-cli-in-docker")
                .map(PathBuf::as_path),
            Some(proj_a.as_path())
        );
        // Legacy pre-7b99b7b basename fallbacks
        assert_eq!(
            map.get("ai-cli-in-docker").map(PathBuf::as_path),
            Some(proj_a.as_path())
        );
        assert_eq!(
            map.get("mikrotik-traffic-counter").map(PathBuf::as_path),
            Some(proj_b.as_path())
        );
        assert_eq!(
            map.get("ssh-only-repo").map(PathBuf::as_path),
            Some(proj_c.as_path())
        );
    }

    #[test]
    fn known_workspace_map_handles_ambiguous_and_deleted_basenames() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());
        store.ensure_profile_dirs("default").unwrap();

        // Two existing projects sharing the same basename -> ambiguous, do not guess
        let dup_a = home.join("dir_a").join("service");
        let dup_b = home.join("dir_b").join("service");
        fs::create_dir_all(&dup_a).unwrap();
        fs::create_dir_all(&dup_b).unwrap();
        store.set_project_profile(&dup_a, "default").unwrap();
        store.set_project_profile(&dup_b, "default").unwrap();

        // One existing + one deleted project sharing a basename -> resolve to the existing one
        let alive = home.join("active").join("aide");
        let deleted = home.join("archive").join("aide");
        fs::create_dir_all(&alive).unwrap();
        store.set_project_profile(&alive, "default").unwrap();
        store.set_project_profile(&deleted, "default").unwrap();

        let map = store.known_workspace_map();
        assert!(!map.contains_key("service"));
        assert_eq!(map.get("aide").map(PathBuf::as_path), Some(alive.as_path()));
    }

    #[test]
    fn options_and_suspended_snapshot_roundtrip_and_clear() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());

        // Defaults are StopAndSave + New + auto_restore + reopen_terminals + max_recents=100 + Balanced
        let def = store.load_options();
        assert_eq!(def, AppOptions::default());
        assert_eq!(def.quit_behavior, QuitBehavior::StopAndSave);
        assert_eq!(def.launch_session_mode, SessionStartMode::New);
        assert!(def.auto_restore_on_launch);
        assert!(def.reopen_terminals_on_restore);
        assert_eq!(def.max_recents, 100);
        assert_eq!(def.terminal_refresh_mode, TerminalRefreshMode::Balanced);
        assert_eq!(DEFAULT_MAX_RECENTS, 100);

        // Cycle through QuitBehavior + SessionStartMode + max_recents + TerminalRefreshMode and persist
        let custom = AppOptions {
            quit_behavior: QuitBehavior::StopNoSave,
            launch_session_mode: SessionStartMode::ContinueRecent,
            auto_restore_on_launch: false,
            reopen_terminals_on_restore: true,
            max_recents: 200,
            terminal_refresh_mode: TerminalRefreshMode::LowCpu,
            notifications: NotificationOptions {
                channel_os_desktop: true,
                channel_terminal_osc: true,
                channel_terminal_bell: false,
                channel_ntfy: true,
                notify_on_permission: true,
                notify_on_ready: true,
                focus_policy: NotifyFocusPolicy::Smart,
                sound_enabled: false,
                cooldown_secs: 15,
                ntfy_server_url: "https://ntfy.example.com/".into(),
                ntfy_topic: "/my-agents".into(),
                ntfy_title_prefix: "MyWork".into(),
                ntfy_token: "tk_secret".into(),
            },
        };
        store.save_options(&custom).unwrap();
        let loaded = store.load_options();
        assert_eq!(loaded, custom);
        assert_eq!(
            loaded.notifications.ntfy_post_url().as_deref(),
            Some("https://ntfy.example.com/my-agents")
        );
        assert_eq!(
            loaded.notifications.effective_ntfy_token().as_deref(),
            Some("tk_secret")
        );
        assert_eq!(
            loaded.notifications.active_channels_summary(),
            "OS + OSC + ntfy (my-agents)"
        );

        // Legacy suspend_on_quit=false migrates cleanly to KeepRunning
        fs::write(
            store.options_file(),
            r#"{"suspend_on_quit": false, "auto_restore_on_launch": true, "reopen_terminals_on_restore": true}"#,
        )
        .unwrap();
        assert_eq!(
            store.load_options().quit_behavior,
            QuitBehavior::KeepRunning
        );

        // Snapshot round-trip and clear
        assert!(store.load_suspended_snapshot().is_none());
        let ws = home.join("proj");
        let snap = SuspendedSnapshot {
            saved_at_epoch: 1_760_000_000,
            sessions: vec![SuspendedSession {
                container_id: "abc123def456".into(),
                container_name: "ai-claude-proj".into(),
                tool_id: "claude-auto".into(),
                profile: "work".into(),
                workspace: ws,
                workspace_name: "proj".into(),
                container_workspace_name: Some("proj".into()),
                session_id: Some("sess-123".into()),
                session_name: Some("fix-bug".into()),
                ssh_agent_enabled: true,
                extra_mounts: vec![ExtraMount {
                    host_path: home.join("shared"),
                    read_only: true,
                }],
                was_attached_in_terminal: true,
                was_active_terminal: true,
            }],
        };
        store.save_suspended_snapshot(&snap).unwrap();
        assert_eq!(store.load_suspended_snapshot(), Some(snap));

        store.clear_suspended_snapshot().unwrap();
        assert!(store.load_suspended_snapshot().is_none());
    }

    #[test]
    fn extra_mounts_roundtrip_strips_primary_dedups_and_keeps_backward_compat() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());
        let primary = home.join("IdeaProjects").join("app");
        let shared = home.join("IdeaProjects").join("shared-lib");
        let docs = home.join("docs");
        fs::create_dir_all(&primary).unwrap();
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir_all(&docs).unwrap();

        assert!(store.get_project_extra_mounts(&primary).is_empty());

        // Primary workspace and duplicates are automatically stripped
        store
            .set_project_extra_mounts(
                &primary,
                &[
                    ExtraMount {
                        host_path: primary.clone(),
                        read_only: false,
                    },
                    ExtraMount {
                        host_path: shared.clone(),
                        read_only: false,
                    },
                    ExtraMount {
                        host_path: shared.clone(),
                        read_only: true,
                    },
                    ExtraMount {
                        host_path: docs.clone(),
                        read_only: true,
                    },
                ],
            )
            .unwrap();

        let loaded = store.get_project_extra_mounts(&primary);
        assert_eq!(
            loaded,
            vec![
                ExtraMount {
                    host_path: resolve_path(&shared),
                    read_only: false,
                },
                ExtraMount {
                    host_path: resolve_path(&docs),
                    read_only: true,
                },
            ]
        );

        // Workspace key also feeds known_workspace_map
        let map = store.known_workspace_map();
        assert_eq!(
            map.get("IdeaProjects-app").map(PathBuf::as_path),
            Some(primary.as_path())
        );

        // Clearing removes the workspace entry cleanly
        store.set_project_extra_mounts(&primary, &[]).unwrap();
        assert!(store.get_project_extra_mounts(&primary).is_empty());
        assert!(!store
            .all_project_extra_mounts()
            .contains_key(&path_to_key(&primary)));

        // Legacy SuspendedSession JSON without extra_mounts field deserializes cleanly
        let legacy_json = r#"{
            "container_id": "abc123",
            "container_name": "ai-claude-app",
            "tool_id": "claude",
            "profile": "default",
            "workspace": "/tmp/app",
            "workspace_name": "app",
            "container_workspace_name": "app",
            "session_id": "s1",
            "session_name": null,
            "ssh_agent_enabled": false,
            "was_attached_in_terminal": true,
            "was_active_terminal": true
        }"#;
        let decoded: SuspendedSession = serde_json::from_str(legacy_json).unwrap();
        assert!(decoded.extra_mounts.is_empty());
    }

    #[test]
    fn ensure_profile_dirs_migrates_legacy_claude_json_safely() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home);

        // 1. Fresh profile does not create an empty 0-byte claude.json or .claude.json placeholder
        let fresh = store.ensure_profile_dirs("fresh").unwrap();
        assert!(!fresh.claude_config.join("claude.json").exists());
        assert!(!fresh.claude_config.join(".claude.json").exists());

        // 2. Empty/whitespace legacy claude.json placeholder is cleaned up without creating .claude.json
        let empty_paths = store.profile_paths("empty_legacy");
        fs::create_dir_all(&empty_paths.claude_config).unwrap();
        fs::write(empty_paths.claude_config.join("claude.json"), "   \n").unwrap();
        store.ensure_profile_dirs("empty_legacy").unwrap();
        assert!(!empty_paths.claude_config.join("claude.json").exists());
        assert!(!empty_paths.claude_config.join(".claude.json").exists());

        // 3. Non-empty legacy claude.json is moved to .claude.json
        let legacy_paths = store.profile_paths("legacy");
        fs::create_dir_all(&legacy_paths.claude_config).unwrap();
        let legacy_payload = r#"{"mcpServers":{"jira":{"command":"uvx"}}}"#;
        fs::write(
            legacy_paths.claude_config.join("claude.json"),
            legacy_payload,
        )
        .unwrap();
        store.ensure_profile_dirs("legacy").unwrap();
        assert!(!legacy_paths.claude_config.join("claude.json").exists());
        assert_eq!(
            fs::read_to_string(legacy_paths.claude_config.join(".claude.json")).unwrap(),
            legacy_payload
        );

        // 4. Non-empty legacy claude.json replaces an empty .claude.json placeholder
        let empty_target = store.profile_paths("empty_target");
        fs::create_dir_all(&empty_target.claude_config).unwrap();
        fs::write(
            empty_target.claude_config.join("claude.json"),
            legacy_payload,
        )
        .unwrap();
        fs::write(empty_target.claude_config.join(".claude.json"), "").unwrap();
        store.ensure_profile_dirs("empty_target").unwrap();
        assert!(!empty_target.claude_config.join("claude.json").exists());
        assert_eq!(
            fs::read_to_string(empty_target.claude_config.join(".claude.json")).unwrap(),
            legacy_payload
        );

        // 5. Existing non-empty .claude.json is never overwritten
        let both = store.profile_paths("both");
        fs::create_dir_all(&both.claude_config).unwrap();
        let existing_target = r#"{"mcpServers":{"new":{"url":"https://example.com"}}}"#;
        fs::write(both.claude_config.join("claude.json"), legacy_payload).unwrap();
        fs::write(both.claude_config.join(".claude.json"), existing_target).unwrap();
        store.ensure_profile_dirs("both").unwrap();
        assert_eq!(
            fs::read_to_string(both.claude_config.join(".claude.json")).unwrap(),
            existing_target
        );
        assert_eq!(
            fs::read_to_string(both.claude_config.join("claude.json")).unwrap(),
            legacy_payload
        );
    }
}
