pub mod build_runner;
pub mod clipboard;
pub mod dir_picker;
pub mod grouping;
pub mod help;
pub mod keybindings;
pub mod lifecycle;
pub mod notifications;
pub mod paste_bridge;
pub mod terminal;
pub mod views;
pub mod worker;

use crate::config::{
    next_notify_cooldown, next_recent_limit, normalize_extra_mounts, prev_notify_cooldown,
    prev_recent_limit, resolve_path, AppOptions, ExtraMount, ProfileStore, QuitBehavior,
    RecentProject, SessionStartMode, SuspendedSession, SuspendedSnapshot, TerminalRefreshMode,
};
use crate::docker::{
    is_valid_repo_dir, launch_tool_detached, list_running_containers, resolve_extra_mounts,
    resolve_repo_dir, ContainerExtraMount, ImageStatus, ImageStatuses, LaunchOptions,
    RunningContainer, Tool, BUILDABLE_TOOLS,
};
use crate::hooks::{
    agy_hooks_installed, codex_hooks_installed, hooks_installed, install_agy_hooks,
    install_codex_hooks, install_hooks, install_opencode_hooks, opencode_hooks_installed,
    uninstall_agy_hooks, uninstall_codex_hooks, uninstall_hooks, uninstall_opencode_hooks,
    HookStatus,
};
use crate::sessions::{claude::hook_to_session_state, AiSession, SessionTool, StateSource};
use anyhow::Result;
use build_runner::{BuildEvent, BuildRunner};
use clipboard::{format_copy_badge, ClipboardBridge, ClipboardCopyFeedback};
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use dir_picker::{autocomplete_directory_input, DirPicker};
use grouping::{
    all_recent_group_keys, all_session_group_keys, build_recent_rows, build_session_rows,
    parent_recent_header_index, parent_session_header_index, RecentGroupBy, RecentRow,
    SessionGroupBy, SessionRow,
};
use help::help_modal_max_scroll;
pub use help::HelpModal;
use keybindings::{
    is_ctrl_c_key, is_mouse_toggle_key, is_terminal_switcher_key, is_terminal_toggle_key,
    resolve_binding, BuildPickerAction, DirPickerAction, DirPickerNewDirAction, DirPromptAction,
    GlobalAction, HelpModalAction, LaunchKeyAction, MountsModalAction, OptionsModalAction,
    SessionsKeyAction, TerminalKeyAction, TerminalSwitcherAction, WorkspacesKeyAction,
    BUILD_PICKER_BINDINGS, DIR_PICKER_BINDINGS, DIR_PICKER_NEW_DIR_BINDINGS, DIR_PROMPT_BINDINGS,
    GLOBAL_BINDINGS, HELP_MODAL_BINDINGS, LAUNCH_BINDINGS, MOUNTS_MODAL_BINDINGS,
    OPTIONS_MODAL_BINDINGS, SESSIONS_BINDINGS, TERMINAL_BINDINGS, TERMINAL_SWITCHER_BINDINGS,
    WORKSPACES_BINDINGS,
};
use lifecycle::{
    collect_suspended_sessions, container_id_matches, start_mounts_restart_job, start_restore_job,
    start_ssh_restart_job, start_suspend_job, suspend_targets_from_containers, RestartSshEvent,
    RestoreEvent, SuspendEvent, SuspendTarget,
};
use notifications::{
    build_pending_terminal_notify, build_test_payload, NotificationDispatcher, NotificationPayload,
    NotificationTracker,
};
use paste_bridge::{
    parse_pasted_host_files, start_clipboard_image_job, start_stage_files_job,
    try_rewrite_all_in_workspace, ActivePasteBridge, PasteBridgeAction, PasteBridgeResult,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use terminal::{EmbeddedTerminal, DEFAULT_PTY_COLS, DEFAULT_PTY_ROWS};
use worker::{RefreshWorker, WorkerEvent};

const UI_POLL_INTERVAL: Duration = Duration::from_millis(50);
const TERMINAL_POLL_INTERVAL: Duration = Duration::from_millis(25);
pub const COPY_FLASH_DURATION: Duration = Duration::from_secs(2);
pub const TAB4_TOP_BAR_HEIGHT: u16 = 3;
pub const TAB4_BOTTOM_BAR_HEIGHT: u16 = 1;
pub const TAB4_CHROME_ROWS: u16 = TAB4_TOP_BAR_HEIGHT + TAB4_BOTTOM_BAR_HEIGHT;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Launch,
    Sessions,
    Workspaces,
    Terminal,
}

impl Tab {
    pub fn index(self) -> usize {
        match self {
            Self::Launch => 0,
            Self::Sessions => 1,
            Self::Workspaces => 2,
            Self::Terminal => 3,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Launch => Self::Sessions,
            Self::Sessions => Self::Workspaces,
            Self::Workspaces => Self::Terminal,
            Self::Terminal => Self::Launch,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Launch => Self::Terminal,
            Self::Sessions => Self::Launch,
            Self::Workspaces => Self::Sessions,
            Self::Terminal => Self::Workspaces,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionFilter {
    All,
    LiveOnly,
    ActiveWorkspace,
}

impl SessionFilter {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::LiveOnly,
            Self::LiveOnly => Self::ActiveWorkspace,
            Self::ActiveWorkspace => Self::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::LiveOnly => "Live Only",
            Self::ActiveWorkspace => "Current Workspace",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspacePane {
    Recents,
    Profiles,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectScope {
    pub path: Option<PathBuf>,
    pub workspace_name: String,
    pub display_name: String,
}

#[derive(Debug, Clone)]
pub enum LaunchAction {
    Launch(Tool),
    SelectWorkspace,
    ManageMounts,
    SelectProfile,
    BuildImages,
    OpenSessions,
}

#[derive(Debug, Clone)]
pub struct LaunchItem {
    pub label: String,
    pub action: LaunchAction,
}

#[derive(Debug, Clone)]
pub enum DirPromptPurpose {
    SelectWorkspace,
    AddExtraMount,
    SelectRepoDir {
        no_cache: bool,
        selected: usize,
    },
    ResumeSession {
        tool: Tool,
        session_tool: SessionTool,
        session_id: String,
        session_name: String,
        profile: String,
        container_workspace_name: Option<String>,
    },
}

impl DirPromptPurpose {
    pub fn allows_create(&self) -> bool {
        !matches!(self, Self::SelectRepoDir { .. })
    }
}

#[derive(Debug, Clone)]
pub enum MountsModalTarget {
    /// Editing persisted workspace mounts (saves immediately without restarting containers).
    Workspace,
    /// Editing mounts for a live running container (stages changes and restarts container on Apply).
    LiveContainer {
        terminal_idx: Option<usize>,
        entry: Box<SuspendedSession>,
        original_mounts: Vec<ExtraMount>,
    },
}

#[derive(Debug, Clone)]
pub struct MountsModal {
    pub primary_workspace: PathBuf,
    pub primary_workspace_name: String,
    pub target: MountsModalTarget,
    pub mounts: Vec<ExtraMount>,
    /// Row 0 = Primary (locked), 1..=mounts.len() = extra mounts,
    /// mounts.len()+1 = "+ Add extra directory...",
    /// mounts.len()+2 (LiveContainer with changes) = "Apply & Restart Container"
    pub selected: usize,
    pub notice: Option<String>,
    pub error: Option<String>,
}

impl MountsModal {
    pub fn is_live(&self) -> bool {
        matches!(self.target, MountsModalTarget::LiveContainer { .. })
    }

    pub fn original_mounts(&self) -> Option<&[ExtraMount]> {
        match &self.target {
            MountsModalTarget::LiveContainer {
                original_mounts, ..
            } => Some(original_mounts),
            MountsModalTarget::Workspace => None,
        }
    }

    pub fn has_changes(&self) -> bool {
        match &self.target {
            MountsModalTarget::LiveContainer {
                original_mounts, ..
            } => {
                let orig = normalize_extra_mounts(&self.primary_workspace, original_mounts);
                let curr = normalize_extra_mounts(&self.primary_workspace, &self.mounts);
                orig != curr
            }
            MountsModalTarget::Workspace => false,
        }
    }

    pub fn add_row_index(&self) -> usize {
        1 + self.mounts.len()
    }

    pub fn apply_row_index(&self) -> Option<usize> {
        if self.is_live() && self.has_changes() {
            Some(2 + self.mounts.len())
        } else {
            None
        }
    }

    pub fn total_rows(&self) -> usize {
        2 + self.mounts.len() + usize::from(self.is_live() && self.has_changes())
    }

    pub fn clamp_selection(&mut self) {
        let max_idx = self.total_rows().saturating_sub(1);
        if self.selected > max_idx {
            self.selected = max_idx;
        }
    }
}

#[derive(Debug, Clone)]
pub struct DirPromptModal {
    pub purpose: DirPromptPurpose,
    pub reason: String,
    pub input: String,
    pub suggestions: Vec<PathBuf>,
    pub suggestion_idx: Option<usize>,
    pub confirm_create_path: Option<PathBuf>,
    pub hint: Option<String>,
    pub error: Option<String>,
    pub dir_picker: Option<DirPicker>,
}

#[derive(Debug, Clone)]
pub struct ProfilePickerModal {
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub struct BuildModal {
    /// 0..4 => BUILDABLE_TOOLS[i], 4 => Build All Images
    pub selected: usize,
    pub no_cache: bool,
    pub repo_dir: Option<PathBuf>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BuildOutcome {
    pub succeeded: Vec<Tool>,
    pub failed: Vec<Tool>,
    pub cancelled: bool,
}

pub const MAX_BUILD_LOG_LINES: usize = 2000;

pub struct ActiveBuild {
    pub targets: Vec<Tool>,
    pub current_index: usize,
    pub current_tool: Tool,
    pub no_cache: bool,
    pub repo_dir: PathBuf,
    pub lines: Vec<String>,
    /// 0 means pinned to bottom (auto-follow live output); >0 is lines scrolled up from bottom.
    pub scroll_from_bottom: usize,
    pub visible: bool,
    pub finished: Option<BuildOutcome>,
    pub runner: Option<BuildRunner>,
}

impl ActiveBuild {
    pub fn is_running(&self) -> bool {
        self.finished.is_none()
    }

    pub fn is_cancelling(&self) -> bool {
        self.runner.as_ref().is_some_and(BuildRunner::is_cancelling)
    }

    pub fn push_line(&mut self, line: String) {
        self.lines.push(line);
        if self.scroll_from_bottom > 0 {
            self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(1);
        }
        if self.lines.len() > MAX_BUILD_LOG_LINES {
            let excess = self.lines.len() - MAX_BUILD_LOG_LINES;
            self.lines.drain(0..excess);
            self.scroll_from_bottom = self.scroll_from_bottom.min(self.lines.len());
        }
    }

    pub fn apply_event(&mut self, ev: BuildEvent) -> bool {
        match ev {
            BuildEvent::TargetStarted { index, tool } => {
                self.current_index = index;
                self.current_tool = tool;
                false
            }
            BuildEvent::LogLine(line) => {
                self.push_line(line);
                false
            }
            BuildEvent::TargetFinished { success } => success,
            BuildEvent::AllFinished {
                succeeded,
                failed,
                cancelled,
            } => {
                self.finished = Some(BuildOutcome {
                    succeeded,
                    failed,
                    cancelled,
                });
                self.runner = None;
                true
            }
        }
    }
}

pub struct TerminalSwitcherModal {
    pub selected: usize,
}

pub struct OptionsModal {
    pub selected: usize,
}

pub struct NotificationEditBuffer {
    pub row: usize,
    pub text: String,
    pub cursor: usize,
}

pub struct NotificationSettingsModal {
    pub selected: usize,
    pub editing: Option<NotificationEditBuffer>,
    pub last_test_result: Option<(bool, String)>,
}

impl NotificationSettingsModal {
    pub fn new() -> Self {
        Self {
            selected: 0,
            editing: None,
            last_test_result: None,
        }
    }
}

pub enum LifecycleModal {
    RestorePrompt {
        snapshot: SuspendedSnapshot,
        selected: usize,
    },
    Suspending {
        total: usize,
        completed: usize,
        current_label: String,
        saving: bool,
        errors: Vec<String>,
        finished: bool,
        receiver: Option<Receiver<SuspendEvent>>,
    },
    Restoring {
        total: usize,
        completed: usize,
        current_label: String,
        remaining: Vec<SuspendedSession>,
        failed_entries: Vec<SuspendedSession>,
        saved_at_epoch: u64,
        opened_terminals: usize,
        active_terminal_target: Option<String>,
        errors: Vec<String>,
        docker_unavailable: bool,
        finished: bool,
        receiver: Option<Receiver<RestoreEvent>>,
    },
    RestartSshConfirm {
        terminal_idx: usize,
        entry: SuspendedSession,
        target_enable: bool,
    },
    RestartingSsh {
        terminal_idx: usize,
        label: String,
        target_enable: bool,
        step: String,
        error: Option<String>,
        finished: bool,
        receiver: Option<Receiver<RestartSshEvent>>,
    },
    RestartMountsConfirm {
        terminal_idx: Option<usize>,
        entry: SuspendedSession,
        original_mounts: Vec<ExtraMount>,
        next_mounts: Vec<ExtraMount>,
    },
    RestartingMounts {
        terminal_idx: Option<usize>,
        label: String,
        next_mounts: Vec<ExtraMount>,
        step: String,
        error: Option<String>,
        finished: bool,
        receiver: Option<Receiver<RestartSshEvent>>,
    },
}

impl LifecycleModal {
    pub fn is_running(&self) -> bool {
        match self {
            Self::RestorePrompt { .. } => false,
            Self::Suspending { finished, .. } => !finished,
            Self::Restoring { finished, .. } => !finished,
            Self::RestartSshConfirm { .. } => false,
            Self::RestartingSsh { finished, .. } => !finished,
            Self::RestartMountsConfirm { .. } => false,
            Self::RestartingMounts { finished, .. } => !finished,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CopyFlash {
    pub label: String,
    pub is_error: bool,
    pub expires_at: Instant,
}

enum SessionSelectionKey {
    Group(String),
    Session(SessionTool, String),
}

enum UiEffect {
    Launch(LaunchOptions),
    Attach {
        container_id: String,
        tmux_session: Option<String>,
        label: String,
        workspace_display: String,
        profile: String,
    },
    TriggerRefresh {
        include_images: bool,
    },
    StopContainer(String),
}

pub struct App {
    pub store: ProfileStore,
    pub active_workspace: PathBuf,
    pub active_profile: String,
    pub tab: Tab,
    pub prev_manager_tab: Tab,

    pub launch_selected: usize,
    pub sessions_selected: usize,
    pub recents_selected: usize,
    pub profiles_selected: usize,
    pub workspace_pane: WorkspacePane,
    pub session_filter: SessionFilter,
    pub tool_filter: Option<SessionTool>,
    pub session_project_scope: Option<ProjectScope>,
    pub session_search_query: String,
    pub session_search_active: bool,
    pub recent_search_query: String,
    pub recent_search_active: bool,
    pub session_group_by: SessionGroupBy,
    pub recent_group_by: RecentGroupBy,
    pub collapsed_session_groups: HashMap<SessionGroupBy, HashSet<String>>,
    pub collapsed_recent_groups: HashMap<RecentGroupBy, HashSet<String>>,

    pub running_containers: Vec<RunningContainer>,
    pub all_sessions: Vec<AiSession>,
    pub image_statuses: Option<ImageStatuses>,
    pub recents: Vec<RecentProject>,
    pub profiles: Vec<String>,
    pub ssh_enabled: bool,
    pub active_extra_mounts: Vec<ExtraMount>,
    pub active_profile_hooks_installed: bool,
    pub profile_hooks_status: HashMap<String, bool>,
    pub last_tool: Option<Tool>,

    pub terminals: Vec<EmbeddedTerminal>,
    pub active_terminal_idx: usize,
    pub next_terminal_id: usize,
    pub terminal_viewport: (u16, u16),

    pub initial_load_done: bool,
    pub is_refreshing: bool,
    pub spinner_tick: usize,
    pub status_message: Option<String>,
    pub creating_profile_input: Option<String>,
    pub dir_prompt_modal: Option<DirPromptModal>,
    pub mounts_modal: Option<MountsModal>,
    pub profile_picker_modal: Option<ProfilePickerModal>,
    pub build_modal: Option<BuildModal>,
    pub active_build: Option<ActiveBuild>,
    pub terminal_switcher_modal: Option<TerminalSwitcherModal>,
    pub options: AppOptions,
    pub saved_snapshot: Option<SuspendedSnapshot>,
    pub options_modal: Option<OptionsModal>,
    pub notification_modal: Option<NotificationSettingsModal>,
    pub help_modal: Option<HelpModal>,
    pub notification_tracker: NotificationTracker,
    pub pending_notifications: Vec<NotificationPayload>,
    pub lifecycle_modal: Option<LifecycleModal>,
    pub active_paste_bridge: Option<ActivePasteBridge>,
    pub pending_clipboard_copies: Vec<String>,
    pub copy_flash: Option<CopyFlash>,
    pub mouse_capture_enabled: bool,
    pub should_quit: bool,
}

impl App {
    pub fn new(store: ProfileStore, workspace: PathBuf, initial_tab: Tab) -> Self {
        let resolved_ws = resolve_path(&workspace);
        let active_profile = store.resolve_active_profile(&resolved_ws);
        let prev_manager_tab = if initial_tab == Tab::Terminal {
            Tab::Launch
        } else {
            initial_tab
        };
        let mut app = Self {
            store,
            active_workspace: resolved_ws,
            active_profile,
            tab: initial_tab,
            prev_manager_tab,
            launch_selected: 0,
            sessions_selected: 0,
            recents_selected: 0,
            profiles_selected: 0,
            workspace_pane: WorkspacePane::Recents,
            session_filter: SessionFilter::All,
            tool_filter: None,
            session_project_scope: None,
            session_search_query: String::new(),
            session_search_active: false,
            recent_search_query: String::new(),
            recent_search_active: false,
            session_group_by: SessionGroupBy::Workspace,
            recent_group_by: RecentGroupBy::Profile,
            collapsed_session_groups: HashMap::new(),
            collapsed_recent_groups: HashMap::new(),
            running_containers: Vec::new(),
            all_sessions: Vec::new(),
            image_statuses: None,
            recents: Vec::new(),
            profiles: Vec::new(),
            ssh_enabled: false,
            active_extra_mounts: Vec::new(),
            active_profile_hooks_installed: false,
            profile_hooks_status: HashMap::new(),
            last_tool: None,
            terminals: Vec::new(),
            active_terminal_idx: 0,
            next_terminal_id: 1,
            terminal_viewport: (DEFAULT_PTY_ROWS, DEFAULT_PTY_COLS),
            initial_load_done: false,
            is_refreshing: true,
            spinner_tick: 0,
            status_message: None,
            creating_profile_input: None,
            dir_prompt_modal: None,
            mounts_modal: None,
            profile_picker_modal: None,
            build_modal: None,
            active_build: None,
            terminal_switcher_modal: None,
            options: AppOptions::default(),
            saved_snapshot: None,
            options_modal: None,
            notification_modal: None,
            help_modal: None,
            notification_tracker: NotificationTracker::default(),
            pending_notifications: Vec::new(),
            lifecycle_modal: None,
            active_paste_bridge: None,
            pending_clipboard_copies: Vec::new(),
            copy_flash: None,
            mouse_capture_enabled: true,
            should_quit: false,
        };
        app.refresh_local_config();
        app
    }

    /// Fast (<1ms) synchronous refresh of tiny local config files only — never runs Docker or parses transcripts.
    pub fn refresh_local_config(&mut self) {
        self.options = self.store.load_options();
        self.store.max_recents = self.store.effective_max_recents(self.options.max_recents);
        self.profiles = self.store.list_profiles();
        self.recents = self.store.list_recents(&self.active_profile);
        self.ssh_enabled = self.store.should_mount_ssh_agent(&self.active_workspace);
        self.active_extra_mounts = self.store.get_project_extra_mounts(&self.active_workspace);
        self.last_tool = self
            .store
            .get_project_last_tool(&self.active_workspace)
            .and_then(|id| Tool::from_id(&id));
        self.profile_hooks_status.clear();
        for p in &self.profiles {
            let paths = self.store.profile_paths(p);
            self.profile_hooks_status.insert(
                p.clone(),
                hooks_installed(&paths.claude_config)
                    || codex_hooks_installed(&paths.codex_config)
                    || opencode_hooks_installed(&paths.opencode_config)
                    || agy_hooks_installed(&paths.antigravity_config),
            );
        }
        self.active_profile_hooks_installed = self.profile_has_hooks(&self.active_profile);
        self.saved_snapshot = self.store.load_suspended_snapshot();
        self.clamp_selections();
    }

    pub fn has_modal_open(&self) -> bool {
        self.active_build.as_ref().is_some_and(|b| b.visible)
            || self.build_modal.is_some()
            || self.dir_prompt_modal.is_some()
            || self.mounts_modal.is_some()
            || self.profile_picker_modal.is_some()
            || self.creating_profile_input.is_some()
            || self.terminal_switcher_modal.is_some()
            || self.options_modal.is_some()
            || self.notification_modal.is_some()
            || self.help_modal.is_some()
            || self.lifecycle_modal.is_some()
    }

    pub fn profile_has_hooks(&self, profile: &str) -> bool {
        self.profile_hooks_status
            .get(profile)
            .copied()
            .unwrap_or(false)
    }

    pub fn hooks_enabled_count(&self) -> usize {
        self.profile_hooks_status.values().filter(|&&v| v).count()
    }

    /// Applies an async background snapshot while preserving the currently highlighted group header or session.
    pub fn apply_snapshot(
        &mut self,
        running_containers: Vec<RunningContainer>,
        all_sessions: Vec<AiSession>,
        image_statuses: Option<ImageStatuses>,
    ) {
        let prev_selection = self.current_session_selection_key();

        self.running_containers = running_containers;
        self.all_sessions = all_sessions;
        if let Some(imgs) = image_statuses {
            self.image_statuses = Some(imgs);
        }
        self.initial_load_done = true;

        if let Some(sel) = prev_selection {
            self.restore_session_selection_key(&sel);
        }
        self.clamp_selections();
        self.evaluate_notifications();
    }

    pub fn evaluate_notifications(&mut self) {
        let active_cid = self
            .terminals
            .get(self.active_terminal_idx)
            .map(|t| t.container_id.as_str());
        let on_terminal = self.tab == Tab::Terminal;
        let alerts = self.notification_tracker.evaluate(
            &self.options.notifications,
            &self.all_sessions,
            active_cid,
            on_terminal,
        );
        if !alerts.is_empty() {
            self.pending_notifications.extend(alerts);
        }
    }

    /// Applies lightweight Claude/Codex hook updates to already-loaded live sessions without re-running `docker ps`.
    pub fn apply_hook_states(
        &mut self,
        hook_updates: Vec<(SessionTool, String, HashMap<String, HookStatus>)>,
    ) -> bool {
        if hook_updates.is_empty() {
            return false;
        }
        let mut changed = false;
        for (tool, profile, by_sid) in hook_updates {
            let mut by_hostname: HashMap<&str, &HookStatus> = HashMap::new();
            for h in by_sid.values() {
                if let Some(host) = h.hostname.as_deref() {
                    let replace = match by_hostname.get(host) {
                        Some(existing) => h.updated_at > existing.updated_at,
                        None => true,
                    };
                    if replace {
                        by_hostname.insert(host, h);
                    }
                }
            }

            for sess in &mut self.all_sessions {
                if sess.tool != tool || sess.profile != profile {
                    continue;
                }
                let matched = by_sid.get(&sess.session_id).or_else(|| {
                    sess.live_container.as_ref().and_then(|c| {
                        by_hostname
                            .iter()
                            .find(|(host, _)| container_id_matches(&c.id, host))
                            .map(|(_, h)| *h)
                    })
                });

                if let Some(h) = matched {
                    if sess.live_container.is_some() {
                        let new_state = hook_to_session_state(h);
                        if sess.state != new_state || sess.state_source != StateSource::Hook {
                            sess.state = new_state;
                            sess.state_source = StateSource::Hook;
                            changed = true;
                        }
                        if h.updated_at > sess.updated_at {
                            sess.updated_at = h.updated_at;
                        }
                    }
                }
            }
        }
        if changed {
            self.evaluate_notifications();
        }
        changed
    }

    pub fn session_matches_project_path(
        &self,
        sess: &AiSession,
        target_path: &std::path::Path,
    ) -> bool {
        let resolved_target = resolve_path(target_path);
        if let Some(ws) = &sess.host_workspace {
            return resolve_path(ws) == resolved_target;
        }
        let target_ws_name = self.store.unique_workspace_name(&resolved_target);
        !sess.workspace_name.is_empty() && sess.workspace_name == target_ws_name
    }

    pub fn session_matches_scope(&self, sess: &AiSession, scope: &ProjectScope) -> bool {
        if let Some(target_path) = &scope.path {
            return self.session_matches_project_path(sess, target_path);
        }
        (!scope.workspace_name.is_empty() && sess.workspace_name == scope.workspace_name)
            || sess.display_workspace_full(&self.store) == scope.display_name
    }

    pub fn sessions_for_project(&self, project_path: &std::path::Path) -> Vec<&AiSession> {
        self.all_sessions
            .iter()
            .filter(|s| self.session_matches_project_path(s, project_path))
            .collect()
    }

    pub fn project_session_counts(&self, project_path: &std::path::Path) -> (usize, usize) {
        let mut total = 0usize;
        let mut live = 0usize;
        for s in &self.all_sessions {
            if self.session_matches_project_path(s, project_path) {
                total += 1;
                if s.is_live() {
                    live += 1;
                }
            }
        }
        (total, live)
    }

    fn session_matches_search(&self, s: &AiSession, query: &str) -> bool {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|t| t.to_ascii_lowercase())
            .collect();
        if terms.is_empty() {
            return true;
        }
        let haystack = [
            s.session_id.as_str(),
            s.custom_title.as_deref().unwrap_or(""),
            s.slug.as_deref().unwrap_or(""),
            s.summary.as_deref().unwrap_or(""),
            s.first_prompt.as_deref().unwrap_or(""),
            s.last_prompt.as_deref().unwrap_or(""),
            s.profile.as_str(),
            s.git_branch.as_deref().unwrap_or(""),
            s.workspace_name.as_str(),
            &s.display_workspace_full(&self.store),
            s.tool.badge(),
            s.tool.display_name(),
            s.live_container
                .as_ref()
                .map(|c| c.name.as_str())
                .unwrap_or(""),
        ]
        .join("\n")
        .to_ascii_lowercase();
        terms.iter().all(|term| haystack.contains(term))
    }

    fn recent_matches_search(&self, p: &RecentProject, query: &str) -> bool {
        let terms: Vec<String> = query
            .split_whitespace()
            .map(|t| t.to_ascii_lowercase())
            .collect();
        if terms.is_empty() {
            return true;
        }
        let display = self.store.format_display_path(&p.path);
        let raw_path = p.path.to_string_lossy();
        let haystack = format!(
            "{display}\n{raw_path}\n{}\n{}",
            p.profile,
            p.last_tool.as_deref().unwrap_or("")
        )
        .to_ascii_lowercase();
        terms.iter().all(|term| haystack.contains(term))
    }

    pub fn filtered_recents(&self) -> Vec<&RecentProject> {
        self.recents
            .iter()
            .filter(|p| self.recent_matches_search(p, &self.recent_search_query))
            .collect()
    }

    pub fn filtered_sessions(&self) -> Vec<&AiSession> {
        let active_ws_name = self.store.unique_workspace_name(&self.active_workspace);
        self.all_sessions
            .iter()
            .filter(|s| {
                if let Some(scope) = &self.session_project_scope {
                    if !self.session_matches_scope(s, scope) {
                        return false;
                    }
                }
                if let Some(tf) = self.tool_filter {
                    if s.tool != tf {
                        return false;
                    }
                }
                match self.session_filter {
                    SessionFilter::All => true,
                    SessionFilter::LiveOnly => s.is_live(),
                    SessionFilter::ActiveWorkspace => {
                        s.workspace_name == active_ws_name
                            || s.host_workspace.as_deref() == Some(self.active_workspace.as_path())
                    }
                }
            })
            .filter(|s| self.session_matches_search(s, &self.session_search_query))
            .collect()
    }

    pub fn session_rows(&self) -> Vec<SessionRow<'_>> {
        let filtered = self.filtered_sessions();
        let empty = HashSet::new();
        let collapsed = self
            .collapsed_session_groups
            .get(&self.session_group_by)
            .unwrap_or(&empty);
        build_session_rows(&filtered, &self.store, self.session_group_by, collapsed)
    }

    pub fn recent_rows(&self) -> Vec<RecentRow<'_>> {
        let filtered = self.filtered_recents();
        let empty = HashSet::new();
        let collapsed = self
            .collapsed_recent_groups
            .get(&self.recent_group_by)
            .unwrap_or(&empty);
        build_recent_rows(
            &filtered,
            &self.store,
            &self.active_profile,
            &self.profile_hooks_status,
            self.recent_group_by,
            collapsed,
        )
    }

    pub fn selected_session(&self) -> Option<&AiSession> {
        let rows = self.session_rows();
        match rows.get(self.sessions_selected) {
            Some(SessionRow::Session(s)) => Some(*s),
            _ => None,
        }
    }

    fn current_session_selection_key(&self) -> Option<SessionSelectionKey> {
        let rows = self.session_rows();
        match rows.get(self.sessions_selected)? {
            SessionRow::GroupHeader { key, .. } => Some(SessionSelectionKey::Group(key.clone())),
            SessionRow::Session(s) => {
                Some(SessionSelectionKey::Session(s.tool, s.session_id.clone()))
            }
        }
    }

    fn restore_session_selection_key(&mut self, target: &SessionSelectionKey) {
        let rows = self.session_rows();
        let found = rows.iter().position(|row| match (target, row) {
            (SessionSelectionKey::Group(k), SessionRow::GroupHeader { key, .. }) => k == key,
            (SessionSelectionKey::Session(t, id), SessionRow::Session(s)) => {
                s.tool == *t && s.session_id == *id
            }
            _ => false,
        });
        if let Some(idx) = found {
            self.sessions_selected = idx;
        }
    }

    fn toggle_session_group_collapse(&mut self, key: &str, force: Option<bool>) {
        let set = self
            .collapsed_session_groups
            .entry(self.session_group_by)
            .or_default();
        match force {
            Some(true) => {
                set.insert(key.to_string());
            }
            Some(false) => {
                set.remove(key);
            }
            None => {
                if !set.remove(key) {
                    set.insert(key.to_string());
                }
            }
        }
    }

    fn toggle_recent_group_collapse(&mut self, key: &str, force: Option<bool>) {
        let set = self
            .collapsed_recent_groups
            .entry(self.recent_group_by)
            .or_default();
        match force {
            Some(true) => {
                set.insert(key.to_string());
            }
            Some(false) => {
                set.remove(key);
            }
            None => {
                if !set.remove(key) {
                    set.insert(key.to_string());
                }
            }
        }
    }

    pub fn tool_image_status(&self, tool: Tool) -> Option<&ImageStatus> {
        self.image_statuses.as_ref().map(|imgs| imgs.for_tool(tool))
    }

    pub fn tool_image_built(&self, tool: Tool) -> Option<bool> {
        self.tool_image_status(tool).map(|s| s.built)
    }

    pub fn spinner_char(&self) -> char {
        const FRAMES: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
        FRAMES[(self.spinner_tick / 2) % FRAMES.len()]
    }

    pub fn active_workspace_session_counts(&self) -> (usize, usize) {
        let active_ws_name = self.store.unique_workspace_name(&self.active_workspace);
        let mut total = 0usize;
        let mut live = 0usize;
        for s in &self.all_sessions {
            if s.workspace_name == active_ws_name
                || s.host_workspace.as_deref() == Some(self.active_workspace.as_path())
            {
                total += 1;
                if s.is_live() {
                    live += 1;
                }
            }
        }
        (total, live)
    }

    pub fn launch_items(&self) -> Vec<LaunchItem> {
        let mut items = Vec::new();
        if let Some(tool) = self.last_tool {
            items.push(LaunchItem {
                label: format!("Launch Last Used ({})", tool.display_name()),
                action: LaunchAction::Launch(tool),
            });
        }
        items.push(LaunchItem {
            label: "Launch Claude Code (Standard)".into(),
            action: LaunchAction::Launch(Tool::Claude),
        });
        items.push(LaunchItem {
            label: "Launch Claude Code (Auto Mode)".into(),
            action: LaunchAction::Launch(Tool::ClaudeAuto),
        });
        items.push(LaunchItem {
            label: "Launch Claude Code (Dangerous Mode)".into(),
            action: LaunchAction::Launch(Tool::ClaudeDangerous),
        });
        items.push(LaunchItem {
            label: "Launch Antigravity CLI".into(),
            action: LaunchAction::Launch(Tool::Antigravity),
        });
        items.push(LaunchItem {
            label: "Launch OpenAI Codex".into(),
            action: LaunchAction::Launch(Tool::Codex),
        });
        items.push(LaunchItem {
            label: "Launch OpenCode".into(),
            action: LaunchAction::Launch(Tool::OpenCode),
        });
        items.push(LaunchItem {
            label: "Open / Create Workspace Folder...  [w]".into(),
            action: LaunchAction::SelectWorkspace,
        });
        items.push(LaunchItem {
            label: if self.active_extra_mounts.is_empty() {
                "Manage Extra Mounted Directories...  [m]".into()
            } else {
                format!(
                    "Manage Extra Mounted Directories (+{})...  [m]",
                    self.active_extra_mounts.len()
                )
            },
            action: LaunchAction::ManageMounts,
        });
        items.push(LaunchItem {
            label: "Choose / Create Profile...  [p]".into(),
            action: LaunchAction::SelectProfile,
        });
        items.push(LaunchItem {
            label: "Build / Rebuild Docker Images...  [b]".into(),
            action: LaunchAction::BuildImages,
        });
        items.push(LaunchItem {
            label: if !self.initial_load_done {
                format!(
                    "Inspect Tracked AI Sessions ({} loading...)",
                    self.spinner_char()
                )
            } else {
                format!(
                    "Inspect Tracked AI Sessions ({} total, {} live)",
                    self.all_sessions.len(),
                    self.all_sessions.iter().filter(|s| s.is_live()).count()
                )
            },
            action: LaunchAction::OpenSessions,
        });
        items
    }

    fn clamp_selections(&mut self) {
        let launch_len = self.launch_items().len();
        if launch_len > 0 && self.launch_selected >= launch_len {
            self.launch_selected = launch_len - 1;
        }
        let sess_len = self.session_rows().len();
        if sess_len == 0 {
            self.sessions_selected = 0;
        } else if self.sessions_selected >= sess_len {
            self.sessions_selected = sess_len - 1;
        }
        let recents_len = self.recent_rows().len();
        if recents_len == 0 {
            self.recents_selected = 0;
        } else if self.recents_selected >= recents_len {
            self.recents_selected = recents_len - 1;
        }
        if !self.profiles.is_empty() && self.profiles_selected >= self.profiles.len() {
            self.profiles_selected = self.profiles.len() - 1;
        }
    }

    fn toggle_hooks_for_profile(&mut self, profile: &str) {
        let paths = self.store.profile_paths(profile);
        let all_on = hooks_installed(&paths.claude_config)
            && codex_hooks_installed(&paths.codex_config)
            && opencode_hooks_installed(&paths.opencode_config)
            && agy_hooks_installed(&paths.antigravity_config);

        if all_on {
            let res = uninstall_hooks(&paths.claude_config)
                .and_then(|()| uninstall_codex_hooks(&paths.codex_config))
                .and_then(|()| uninstall_opencode_hooks(&paths.opencode_config))
                .and_then(|()| uninstall_agy_hooks(&paths.antigravity_config));
            match res {
                Ok(()) => {
                    self.status_message = Some(format!(
                        "Uninstalled Claude + Codex + OpenCode + Antigravity hooks for '{profile}'."
                    ));
                }
                Err(e) => {
                    self.status_message = Some(format!("Failed to uninstall hooks: {e}"));
                }
            }
        } else {
            let res = install_hooks(&paths.claude_config)
                .and_then(|()| install_codex_hooks(&paths.codex_config))
                .and_then(|()| install_opencode_hooks(&paths.opencode_config))
                .and_then(|()| install_agy_hooks(&paths.antigravity_config));
            match res {
                Ok(()) => {
                    self.status_message = Some(format!(
                        "Installed Claude + Codex + OpenCode + Antigravity hooks for '{profile}'."
                    ));
                }
                Err(e) => {
                    self.status_message = Some(format!("Failed to install hooks: {e}"));
                }
            }
        }
        self.refresh_local_config();
    }

    fn handle_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        if is_mouse_toggle_key(key) {
            self.toggle_mouse_capture();
            return None;
        }

        // Embedded Terminal tab captures nearly all keys directly — EXCEPT when a modal overlay is open,
        // or when a Tab 4 shortcut in `TERMINAL_BINDINGS` matches, or when closing an ended tab.
        let modal_open = self.has_modal_open();

        if self.tab == Tab::Terminal && !modal_open && !self.terminals.is_empty() {
            if let Some(action) = resolve_binding(TERMINAL_BINDINGS, key) {
                match action {
                    TerminalKeyAction::ToggleManager => {
                        self.tab = self.prev_manager_tab;
                        return None;
                    }
                    TerminalKeyAction::OpenHelp => {
                        self.open_help_modal(Tab::Terminal);
                        return None;
                    }
                    TerminalKeyAction::OpenSwitcher => {
                        self.open_terminal_switcher();
                        return None;
                    }
                    TerminalKeyAction::NextTab => {
                        self.cycle_terminal(true);
                        return None;
                    }
                    TerminalKeyAction::PrevTab => {
                        self.cycle_terminal(false);
                        return None;
                    }
                    TerminalKeyAction::CloseTab => {
                        self.close_active_terminal();
                        return None;
                    }
                    TerminalKeyAction::ToggleMouseCapture => {
                        self.toggle_mouse_capture();
                        return None;
                    }
                    TerminalKeyAction::ScrollUpHalfPage | TerminalKeyAction::ScrollDownHalfPage => {
                        if let Some(term) = self.terminals.get_mut(self.active_terminal_idx) {
                            if term.mouse_protocol().0 == vt100::MouseProtocolMode::None {
                                let half_page = (self.terminal_viewport.0 / 2).max(1) as isize;
                                let delta = if action == TerminalKeyAction::ScrollUpHalfPage {
                                    half_page
                                } else {
                                    -half_page
                                };
                                term.scroll_scrollback(delta);
                                return None;
                            }
                        }
                    }
                    TerminalKeyAction::PasteClipboardImageExplicit
                    | TerminalKeyAction::PasteClipboardImageAuto => {
                        let explicit_img_paste =
                            action == TerminalKeyAction::PasteClipboardImageExplicit;
                        if let Some(term) = self.terminals.get(self.active_terminal_idx) {
                            if !term.is_exited() {
                                if self.active_paste_bridge.is_none() {
                                    let rx = start_clipboard_image_job(
                                        term.id,
                                        term.container_id.clone(),
                                        explicit_img_paste,
                                    );
                                    self.active_paste_bridge = Some(ActivePasteBridge {
                                        label: "IMAGE".into(),
                                        receiver: rx,
                                    });
                                }
                                return None;
                            }
                        }
                    }
                }
            }

            if let Some(term) = self.terminals.get_mut(self.active_terminal_idx) {
                if term.is_exited() {
                    match key.code {
                        KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => {
                            self.close_active_terminal();
                        }
                        KeyCode::Char('r') => {
                            let cid = term.container_id.clone();
                            let tmux_session = term.tmux_session.clone();
                            let label = term.label.clone();
                            let ws = term.workspace_display.clone();
                            let profile = term.profile.clone();
                            self.close_active_terminal();
                            return Some(UiEffect::Attach {
                                container_id: cid,
                                tmux_session,
                                label,
                                workspace_display: ws,
                                profile,
                            });
                        }
                        _ => {}
                    }
                    return None;
                }
                term.send_key(key);
            }
            return None;
        }

        if is_ctrl_c_key(key) {
            if matches!(
                self.lifecycle_modal,
                Some(LifecycleModal::Suspending { .. })
            ) {
                self.should_quit = true;
            } else {
                self.request_quit();
            }
            return None;
        }

        // Handle lifecycle modals (Restore prompt / Stop / Restore progress) first
        if self.lifecycle_modal.is_some() {
            return self.handle_lifecycle_modal_key(key);
        }

        // Handle Keyboard Shortcuts Help modal ('?' / 'F1') if active
        if self.help_modal.is_some() {
            return self.handle_help_modal_key(key);
        }

        // Handle Notification Settings modal ('n' inside Options) before Options modal
        if self.notification_modal.is_some() {
            return self.handle_notification_modal_key(key);
        }

        // Handle Options modal ('o') if active
        if self.options_modal.is_some() {
            return self.handle_options_modal_key(key);
        }

        // Handle embedded live Build Log modal if visible
        if self.active_build.as_ref().is_some_and(|b| b.visible) {
            return self.handle_build_log_key(key);
        }

        // Handle inline Build Target Picker modal if active
        if self.build_modal.is_some() {
            return self.handle_build_modal_key(key);
        }

        // Handle inline Directory Prompt modal (Open/Create Folder, Extra Mount, Repo Dir, or Resume in Dir) if active
        if self.dir_prompt_modal.is_some() {
            return self.handle_dir_prompt_key(key);
        }

        // Handle Mounted Directories modal ('m') if active
        if self.mounts_modal.is_some() {
            return self.handle_mounts_modal_key(key);
        }

        // Handle inline Profile Picker modal if active
        if self.profile_picker_modal.is_some() {
            return self.handle_profile_picker_key(key);
        }

        // Handle inline "Create New Profile" modal input if active
        if let Some(mut buf) = self.creating_profile_input.take() {
            match key.code {
                KeyCode::Esc => {
                    self.status_message = Some("Canceled profile creation.".into());
                }
                KeyCode::Enter => {
                    let name = buf.trim().to_string();
                    if name.is_empty() {
                        self.status_message = Some("Profile name cannot be empty.".into());
                    } else {
                        match self
                            .store
                            .set_active_profile(&name, Some(&self.active_workspace))
                        {
                            Ok(()) => {
                                self.active_profile = name.clone();
                                self.status_message =
                                    Some(format!("Created and activated profile '{name}'."));
                                self.refresh_local_config();
                                return Some(UiEffect::TriggerRefresh {
                                    include_images: false,
                                });
                            }
                            Err(e) => {
                                self.status_message = Some(format!("Error: {e}"));
                            }
                        }
                    }
                }
                KeyCode::Backspace => {
                    buf.pop();
                    self.creating_profile_input = Some(buf);
                }
                KeyCode::Char(c) => {
                    buf.push(c);
                    self.creating_profile_input = Some(buf);
                }
                _ => {
                    self.creating_profile_input = Some(buf);
                }
            }
            return None;
        }

        // Handle Terminal Quick-Switch modal if active
        if self.terminal_switcher_modal.is_some() {
            return self.handle_terminal_switcher_key(key);
        }

        // Open Terminal Quick-Switch modal with F8 / Ctrl+Q from any tab when terminals are open
        if is_terminal_switcher_key(key) {
            self.open_terminal_switcher();
            return None;
        }

        // Toggle back into Tab::Terminal with F12 / Ctrl+\ when terminals are open
        if is_terminal_toggle_key(key) {
            if self.tab == Tab::Terminal {
                self.tab = self.prev_manager_tab;
            } else if !self.terminals.is_empty() {
                self.prev_manager_tab = self.tab;
                self.tab = Tab::Terminal;
            } else {
                self.status_message = Some(
                    "No open terminal tabs yet. Launch a tool or press 'a' on a live session."
                        .into(),
                );
            }
            return None;
        }

        // Handle inline '/' search typing on Tab 2 / Tab 3 before global navigation shortcuts
        if self.is_search_input_active() {
            return self.handle_active_search_key(key);
        }

        // Global navigation keys (driven by `GLOBAL_BINDINGS`)
        if let Some(action) = resolve_binding(GLOBAL_BINDINGS, key) {
            match action {
                GlobalAction::Escape => {
                    if self.tab == Tab::Sessions {
                        if !self.session_search_query.is_empty() {
                            self.session_search_query.clear();
                            self.sessions_selected = 0;
                            self.clamp_selections();
                            self.status_message = Some("Cleared session search.".into());
                            return None;
                        }
                        if self.session_project_scope.take().is_some() {
                            self.sessions_selected = 0;
                            self.clamp_selections();
                            self.status_message = Some("Cleared project scope filter.".into());
                            return None;
                        }
                    } else if self.tab == Tab::Workspaces && !self.recent_search_query.is_empty() {
                        self.recent_search_query.clear();
                        self.recents_selected = 0;
                        self.clamp_selections();
                        self.status_message = Some("Cleared project search.".into());
                        return None;
                    }
                    self.request_quit();
                    return None;
                }
                GlobalAction::Quit | GlobalAction::ForceQuit => {
                    self.request_quit();
                    return None;
                }
                GlobalAction::OpenHelp => {
                    self.open_help_modal(self.tab);
                    return None;
                }
                GlobalAction::OpenOptions => {
                    self.open_options_modal();
                    return None;
                }
                GlobalAction::SwitchTab(next) => {
                    self.switch_tab(next);
                    return None;
                }
                GlobalAction::NextTab => {
                    self.switch_tab(self.tab.next());
                    return None;
                }
                GlobalAction::PrevTab => {
                    self.switch_tab(self.tab.prev());
                    return None;
                }
                GlobalAction::ForceRefresh => {
                    self.refresh_local_config();
                    self.status_message =
                        Some("Refreshing containers, images, and AI sessions...".into());
                    return Some(UiEffect::TriggerRefresh {
                        include_images: true,
                    });
                }
                GlobalAction::OpenBuild => {
                    self.open_build_or_log();
                    return None;
                }
                GlobalAction::ToggleTerminal => {
                    if self.tab == Tab::Terminal {
                        self.tab = self.prev_manager_tab;
                    } else if !self.terminals.is_empty() {
                        self.prev_manager_tab = self.tab;
                        self.tab = Tab::Terminal;
                    }
                    return None;
                }
                GlobalAction::OpenTerminalSwitcher => {
                    self.open_terminal_switcher();
                    return None;
                }
                GlobalAction::ToggleMouseCapture => {
                    self.toggle_mouse_capture();
                    return None;
                }
            }
        }

        match self.tab {
            Tab::Launch => self.handle_launch_key(key),
            Tab::Sessions => self.handle_sessions_key(key),
            Tab::Workspaces => self.handle_workspaces_key(key),
            Tab::Terminal => None,
        }
    }

    pub fn switch_tab(&mut self, next: Tab) {
        if self.tab != Tab::Terminal {
            self.prev_manager_tab = self.tab;
        }
        self.session_search_active = false;
        self.recent_search_active = false;
        self.tab = next;
    }

    pub fn is_search_input_active(&self) -> bool {
        (self.tab == Tab::Sessions && self.session_search_active)
            || (self.tab == Tab::Workspaces && self.recent_search_active)
    }

    fn handle_active_search_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let is_sessions = self.tab == Tab::Sessions;
        match key.code {
            KeyCode::Esc => {
                if is_sessions {
                    self.session_search_active = false;
                    self.session_search_query.clear();
                    self.sessions_selected = 0;
                    self.status_message = Some("Cleared session search.".into());
                } else {
                    self.recent_search_active = false;
                    self.recent_search_query.clear();
                    self.recents_selected = 0;
                    self.status_message = Some("Cleared project search.".into());
                }
                self.clamp_selections();
            }
            KeyCode::Enter => {
                if is_sessions {
                    self.session_search_active = false;
                    self.status_message = if self.session_search_query.is_empty() {
                        None
                    } else {
                        Some(format!(
                            "Locked session filter '{}' (Esc to clear).",
                            self.session_search_query
                        ))
                    };
                } else {
                    self.recent_search_active = false;
                    self.status_message = if self.recent_search_query.is_empty() {
                        None
                    } else {
                        Some(format!(
                            "Locked project filter '{}' (Esc to clear).",
                            self.recent_search_query
                        ))
                    };
                }
            }
            KeyCode::Up => {
                if is_sessions {
                    let len = self.session_rows().len();
                    if len > 0 {
                        self.sessions_selected = if self.sessions_selected == 0 {
                            len - 1
                        } else {
                            self.sessions_selected - 1
                        };
                    }
                } else {
                    let len = self.recent_rows().len();
                    if len > 0 {
                        self.recents_selected = if self.recents_selected == 0 {
                            len - 1
                        } else {
                            self.recents_selected - 1
                        };
                    }
                }
            }
            KeyCode::Down => {
                if is_sessions {
                    let len = self.session_rows().len();
                    if len > 0 {
                        self.sessions_selected = (self.sessions_selected + 1) % len;
                    }
                } else {
                    let len = self.recent_rows().len();
                    if len > 0 {
                        self.recents_selected = (self.recents_selected + 1) % len;
                    }
                }
            }
            KeyCode::Backspace => {
                if is_sessions {
                    self.session_search_query.pop();
                    self.sessions_selected = 0;
                } else {
                    self.recent_search_query.pop();
                    self.recents_selected = 0;
                }
                self.clamp_selections();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if is_sessions {
                    self.session_search_query.clear();
                    self.sessions_selected = 0;
                } else {
                    self.recent_search_query.clear();
                    self.recents_selected = 0;
                }
                self.clamp_selections();
            }
            KeyCode::Char(c)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                if is_sessions {
                    self.session_search_query.push(c);
                    self.sessions_selected = 0;
                } else {
                    self.recent_search_query.push(c);
                    self.recents_selected = 0;
                }
                self.clamp_selections();
            }
            _ => {}
        }
        None
    }

    pub fn scope_sessions_to_project(&mut self, scope: ProjectScope, clear_search: bool) {
        if clear_search {
            self.session_search_query.clear();
            self.session_search_active = false;
        }
        if self.session_filter == SessionFilter::ActiveWorkspace {
            self.session_filter = SessionFilter::All;
        }
        if let Some(set) = self
            .collapsed_session_groups
            .get_mut(&self.session_group_by)
        {
            set.remove(&scope.display_name);
        }
        let msg = format!(
            "Scoped sessions to project '{}' ('p' or Esc to clear).",
            scope.display_name
        );
        self.session_project_scope = Some(scope);
        self.sessions_selected = 0;
        self.clamp_selections();
        self.status_message = Some(msg);
    }

    fn clamp_terminal_indices(&mut self) {
        if self.terminals.is_empty() {
            self.active_terminal_idx = 0;
            self.terminal_switcher_modal = None;
            if self.tab == Tab::Terminal {
                self.tab = self.prev_manager_tab;
            }
        } else {
            let max_idx = self.terminals.len() - 1;
            if self.active_terminal_idx > max_idx {
                self.active_terminal_idx = max_idx;
            }
            if let Some(modal) = &mut self.terminal_switcher_modal {
                if modal.selected > max_idx {
                    modal.selected = max_idx;
                }
            }
        }
    }

    pub fn close_active_terminal(&mut self) {
        if self.terminals.is_empty() {
            return;
        }
        let idx = self.active_terminal_idx.min(self.terminals.len() - 1);
        let removed = self.terminals.remove(idx);
        let was_last = self.terminals.is_empty();
        self.clamp_terminal_indices();
        if was_last {
            self.status_message = Some(format!(
                "Closed terminal tab '{}' (container {} stays running unless stopped).",
                removed.label, removed.container_id
            ));
        }
    }

    /// Finds the tracked `AiSession` currently matched to this terminal's container.
    pub fn session_for_terminal(&self, term: &EmbeddedTerminal) -> Option<&AiSession> {
        self.all_sessions.iter().find(|s| {
            s.live_container.as_ref().is_some_and(|c| {
                c.id == term.container_id
                    || c.id.starts_with(&term.container_id)
                    || term.container_id.starts_with(&c.id)
            })
        })
    }

    pub fn container_for_terminal(&self, term: &EmbeddedTerminal) -> Option<&RunningContainer> {
        self.running_containers
            .iter()
            .find(|c| container_id_matches(&c.id, &term.container_id))
            .or_else(|| {
                self.session_for_terminal(term)
                    .and_then(|s| s.live_container.as_ref())
            })
    }

    pub fn terminal_ssh_enabled(&self, term: &EmbeddedTerminal) -> bool {
        if let Some(ctr) = self.container_for_terminal(term) {
            if let Some(ssh) = ctr.ssh_enabled {
                return ssh;
            }
            if let Some(ws) = ctr.workspace.as_deref().filter(|w| !w.is_empty()) {
                return self
                    .store
                    .should_mount_ssh_agent(&resolve_path(std::path::Path::new(ws)));
            }
        }
        if let Some(ws) = self
            .session_for_terminal(term)
            .and_then(|s| s.host_workspace.as_deref())
        {
            return self.store.should_mount_ssh_agent(ws);
        }
        self.store.should_mount_ssh_agent(&self.active_workspace)
    }

    pub fn manager_ssh_enabled(&self) -> bool {
        if self.tab == Tab::Sessions {
            if let Some(sess) = self.selected_session() {
                if let Some(ctr) = &sess.live_container {
                    if let Some(ssh) = ctr.ssh_enabled {
                        return ssh;
                    }
                }
                if let Some(ws) = &sess.host_workspace {
                    return self.store.should_mount_ssh_agent(ws);
                }
            }
        }
        self.ssh_enabled
    }

    pub fn terminal_extra_mounts(&self, term: &EmbeddedTerminal) -> Vec<ContainerExtraMount> {
        if let Some(ctr) = self.container_for_terminal(term) {
            return ctr.extra_mounts.clone();
        }
        if let Some(sess) = self.session_for_terminal(term) {
            if let Some(ws) = sess.host_workspace.as_deref() {
                let ws_name = sess
                    .container_workspace_mount_name()
                    .unwrap_or_else(|| self.store.unique_workspace_name(ws));
                let saved = self.store.get_project_extra_mounts(ws);
                return resolve_extra_mounts(&self.store, ws, &ws_name, &saved);
            }
        }
        Vec::new()
    }

    pub fn manager_extra_mounts_count(&self) -> usize {
        if self.tab == Tab::Sessions {
            if let Some(sess) = self.selected_session() {
                if let Some(ctr) = &sess.live_container {
                    return ctr.extra_mounts.len();
                }
                if let Some(ws) = &sess.host_workspace {
                    return self.store.get_project_extra_mounts(ws).len();
                }
            }
        } else if self.tab == Tab::Workspaces && self.workspace_pane == WorkspacePane::Recents {
            let rows = self.recent_rows();
            if let Some(RecentRow::Project(proj)) = rows.get(self.recents_selected) {
                return proj.extra_mounts.len();
            }
        }
        self.active_extra_mounts.len()
    }

    pub fn running_containers_for_workspace(&self, workspace: &std::path::Path) -> usize {
        let resolved_ws = resolve_path(workspace);
        self.running_containers
            .iter()
            .filter(|c| {
                c.workspace
                    .as_deref()
                    .filter(|w| !w.is_empty())
                    .is_some_and(|w| resolve_path(std::path::Path::new(w)) == resolved_ws)
            })
            .count()
    }

    pub fn toggle_mouse_capture(&mut self) {
        self.mouse_capture_enabled = !self.mouse_capture_enabled;
        self.status_message = Some(if self.mouse_capture_enabled {
            "Mouse capture ON (wheel scroll active; F9/Ctrl+_ for plain selection).".into()
        } else {
            "Mouse capture OFF ([SEL MODE] plain drag-to-copy active; F9/Ctrl+_ to restore wheel)."
                .into()
        });
    }

    pub fn terminal_workspace_target(
        &self,
        term: &EmbeddedTerminal,
    ) -> (Option<PathBuf>, Option<String>) {
        let ctr = self.container_for_terminal(term);
        let sess = self.session_for_terminal(term);
        let host_ws = sess.and_then(|s| s.host_workspace.clone()).or_else(|| {
            ctr.and_then(|c| c.workspace.as_deref())
                .filter(|w| !w.is_empty())
                .map(PathBuf::from)
        });
        let container_ws_name = sess
            .and_then(|s| {
                s.container_workspace_mount_name()
                    .or_else(|| Some(s.workspace_name.clone()))
            })
            .or_else(|| ctr.and_then(|c| c.workspace_name.clone()));
        (host_ws, container_ws_name)
    }

    pub fn drain_terminal_clipboard_events(&mut self) -> bool {
        let active_id = if self.tab == Tab::Terminal && !self.has_modal_open() {
            self.terminals.get(self.active_terminal_idx).map(|t| t.id)
        } else {
            None
        };
        let mut latest_active: Option<String> = None;
        for term in &self.terminals {
            for text in term.drain_clipboard_copies() {
                if active_id == Some(term.id) && !text.is_empty() {
                    latest_active = Some(text);
                }
            }
        }
        if let Some(text) = latest_active {
            self.pending_clipboard_copies.push(text);
            return true;
        }
        false
    }

    pub fn apply_clipboard_feedback(&mut self, fb: ClipboardCopyFeedback) {
        let is_error = fb.error.is_some();
        let label = format_copy_badge(fb.char_count, fb.line_count, is_error);
        self.copy_flash = Some(CopyFlash {
            label,
            is_error,
            expires_at: Instant::now() + COPY_FLASH_DURATION,
        });
        if let Some(err) = fb.error {
            self.status_message = Some(format!("Clipboard copy failed: {err}"));
        }
    }

    pub fn expire_copy_flash(&mut self) -> bool {
        if self
            .copy_flash
            .as_ref()
            .is_some_and(|flash| Instant::now() >= flash.expires_at)
        {
            self.copy_flash = None;
            return true;
        }
        false
    }

    pub fn drain_paste_bridge_events(&mut self) {
        let Some(bridge) = self.active_paste_bridge.take() else {
            return;
        };
        match bridge.receiver.try_recv() {
            Ok(PasteBridgeResult {
                terminal_id,
                action,
            }) => match action {
                PasteBridgeAction::InjectPaths(paths_str) => {
                    if let Some(term) = self.terminals.iter_mut().find(|t| t.id == terminal_id) {
                        term.send_paste(&paths_str);
                        self.status_message = Some(format!("Pasted into container: {paths_str}"));
                    }
                }
                PasteBridgeAction::ForwardRawCtrlV => {
                    if let Some(term) = self.terminals.iter_mut().find(|t| t.id == terminal_id) {
                        term.send_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL));
                    }
                }
                PasteBridgeAction::Info(msg) | PasteBridgeAction::Error(msg) => {
                    self.status_message = Some(msg);
                }
            },
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.active_paste_bridge = Some(bridge);
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
    }

    pub fn handle_paste(&mut self, text: String) {
        if text.is_empty() {
            return;
        }
        if self.tab == Tab::Terminal && !self.has_modal_open() {
            let Some((term_id, cid, exited, host_ws, container_ws_name, extra_mounts)) =
                self.terminals.get(self.active_terminal_idx).map(|t| {
                    let (hws, cws) = self.terminal_workspace_target(t);
                    let extra = self.terminal_extra_mounts(t);
                    (t.id, t.container_id.clone(), t.is_exited(), hws, cws, extra)
                })
            else {
                return;
            };
            if exited {
                return;
            }
            if let Some(files) = parse_pasted_host_files(&text) {
                if let Some(rewritten) = try_rewrite_all_in_workspace(
                    &files,
                    host_ws.as_deref(),
                    container_ws_name.as_deref(),
                    &extra_mounts,
                ) {
                    if let Some(term) = self.terminals.get_mut(self.active_terminal_idx) {
                        term.send_paste(&rewritten);
                        self.status_message = Some(format!("Rewrote workspace path: {rewritten}"));
                    }
                    return;
                }
                if self.active_paste_bridge.is_some() {
                    self.status_message =
                        Some("Another file/image stage is already in progress.".into());
                    return;
                }
                let rx = start_stage_files_job(
                    term_id,
                    cid,
                    host_ws,
                    container_ws_name,
                    extra_mounts,
                    files,
                );
                self.active_paste_bridge = Some(ActivePasteBridge {
                    label: "FILE".into(),
                    receiver: rx,
                });
                return;
            }
            if let Some(term) = self.terminals.get_mut(self.active_terminal_idx) {
                term.send_paste(&text);
            }
            return;
        }

        let single_line: String = text.chars().filter(|&c| c != '\r' && c != '\n').collect();
        if single_line.is_empty() {
            return;
        }

        if let Some(modal) = &mut self.notification_modal {
            if let Some(edit) = &mut modal.editing {
                edit.text.insert_str(edit.cursor, &single_line);
                edit.cursor += single_line.len();
            }
            return;
        }
        if let Some(buf) = &mut self.creating_profile_input {
            buf.push_str(&single_line);
            return;
        }
        if let Some(modal) = &mut self.dir_prompt_modal {
            if let Some(picker) = &mut modal.dir_picker {
                if picker.new_dir.is_some() {
                    picker.push_new_dir_str(&single_line);
                }
            } else {
                modal.input.push_str(&single_line);
                modal.confirm_create_path = None;
                modal.error = None;
                modal.hint = None;
            }
            return;
        }

        let search_text: String = text
            .chars()
            .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
            .collect();
        if self.tab == Tab::Sessions && self.session_search_active {
            self.session_search_query.push_str(search_text.trim());
            self.sessions_selected = 0;
            self.clamp_selections();
        } else if self.tab == Tab::Workspaces && self.recent_search_active {
            self.recent_search_query.push_str(search_text.trim());
            self.recents_selected = 0;
            self.clamp_selections();
        }
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent, frame_width: u16, frame_height: u16) {
        if !self.mouse_capture_enabled {
            return;
        }

        let modal_open = self.has_modal_open();

        if self.tab == Tab::Terminal && !modal_open {
            if let Some(term) = self.terminals.get_mut(self.active_terminal_idx) {
                let viewport_h = frame_height.saturating_sub(TAB4_CHROME_ROWS);
                term.handle_mouse(mouse, 0, TAB4_TOP_BAR_HEIGHT, frame_width, viewport_h);
            }
            return;
        }

        let up = match mouse.kind {
            MouseEventKind::ScrollUp => true,
            MouseEventKind::ScrollDown => false,
            _ => return,
        };

        if let Some(build) = self.active_build.as_mut().filter(|b| b.visible) {
            if up {
                build.scroll_from_bottom = build
                    .scroll_from_bottom
                    .saturating_add(3)
                    .min(build.lines.len());
            } else {
                build.scroll_from_bottom = build.scroll_from_bottom.saturating_sub(3);
            }
            return;
        }

        if let Some(help) = self.help_modal.as_mut() {
            let max_scroll = help_modal_max_scroll(help.focused_tab, frame_height);
            if up {
                help.scroll = help.scroll.saturating_sub(3);
            } else {
                help.scroll = help.scroll.saturating_add(3).min(max_scroll);
            }
            return;
        }

        let nav_key = KeyEvent::new(
            if up { KeyCode::Up } else { KeyCode::Down },
            KeyModifiers::NONE,
        );
        if modal_open {
            let _ = self.handle_key(nav_key);
            return;
        }

        match self.tab {
            Tab::Launch => {
                let _ = self.handle_launch_key(nav_key);
            }
            Tab::Sessions => {
                let _ = self.handle_sessions_key(nav_key);
            }
            Tab::Workspaces => {
                let _ = self.handle_workspaces_key(nav_key);
            }
            Tab::Terminal => {}
        }
    }

    pub fn cycle_terminal(&mut self, forward: bool) {
        let len = self.terminals.len();
        if len <= 1 {
            return;
        }
        self.active_terminal_idx = if forward {
            (self.active_terminal_idx + 1) % len
        } else if self.active_terminal_idx == 0 {
            len - 1
        } else {
            self.active_terminal_idx - 1
        };
    }

    pub fn open_terminal_switcher(&mut self) {
        let len = self.terminals.len();
        if len == 0 {
            self.status_message = Some(
                "No open terminal tabs yet. Launch a tool or press 'a' on a live session.".into(),
            );
            return;
        }
        let active = self.active_terminal_idx.min(len - 1);
        self.terminal_switcher_modal = Some(TerminalSwitcherModal { selected: active });
    }

    fn handle_terminal_switcher_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let len = self.terminals.len();
        if len == 0 {
            self.terminal_switcher_modal = None;
            return None;
        }

        let action = resolve_binding(TERMINAL_SWITCHER_BINDINGS, key)?;

        match action {
            TerminalSwitcherAction::ToggleManager => {
                self.terminal_switcher_modal = None;
                if self.tab == Tab::Terminal {
                    self.tab = self.prev_manager_tab;
                }
            }
            TerminalSwitcherAction::CycleNext | TerminalSwitcherAction::MoveDown => {
                if let Some(modal) = &mut self.terminal_switcher_modal {
                    modal.selected = (modal.selected + 1) % len;
                }
            }
            TerminalSwitcherAction::Close => {
                self.terminal_switcher_modal = None;
            }
            TerminalSwitcherAction::MoveUp => {
                if let Some(modal) = &mut self.terminal_switcher_modal {
                    modal.selected = if modal.selected == 0 {
                        len - 1
                    } else {
                        modal.selected - 1
                    };
                }
            }
            TerminalSwitcherAction::Select => {
                if let Some(modal) = self.terminal_switcher_modal.take() {
                    self.active_terminal_idx = modal.selected.min(len - 1);
                    self.switch_tab(Tab::Terminal);
                }
            }
            TerminalSwitcherAction::JumpDigit => {
                if let KeyCode::Char(d @ '1'..='9') = key.code {
                    let idx = (d as u8 - b'1') as usize;
                    if idx < len {
                        self.terminal_switcher_modal = None;
                        self.active_terminal_idx = idx;
                        self.switch_tab(Tab::Terminal);
                    }
                }
            }
            TerminalSwitcherAction::ToggleSsh => {
                let selected_idx = self
                    .terminal_switcher_modal
                    .as_ref()
                    .map(|m| m.selected.min(len - 1))
                    .unwrap_or(0);
                self.open_restart_ssh_confirm_for_terminal(selected_idx);
            }
            TerminalSwitcherAction::ManageMounts => {
                let selected_idx = self
                    .terminal_switcher_modal
                    .as_ref()
                    .map(|m| m.selected.min(len - 1))
                    .unwrap_or(0);
                self.open_mounts_modal_for_terminal(selected_idx);
            }
            TerminalSwitcherAction::OpenHelp => {
                self.terminal_switcher_modal = None;
                self.open_help_modal(Tab::Terminal);
            }
        }
        None
    }

    pub fn open_help_modal(&mut self, focused_tab: Tab) {
        self.help_modal = Some(HelpModal::new(focused_tab));
    }

    fn handle_help_modal_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let modal = self.help_modal.as_mut()?;
        let approx_frame_height = self.terminal_viewport.0.saturating_add(TAB4_CHROME_ROWS);
        let max_scroll = help_modal_max_scroll(modal.focused_tab, approx_frame_height);

        let action = resolve_binding(HELP_MODAL_BINDINGS, key)?;
        match action {
            HelpModalAction::Close => {
                self.help_modal = None;
            }
            HelpModalAction::ScrollUp => {
                modal.scroll = modal.scroll.saturating_sub(1);
            }
            HelpModalAction::ScrollDown => {
                modal.scroll = modal.scroll.saturating_add(1).min(max_scroll);
            }
            HelpModalAction::PageUp => {
                modal.scroll = modal.scroll.saturating_sub(10);
            }
            HelpModalAction::PageDown => {
                modal.scroll = modal.scroll.saturating_add(10).min(max_scroll);
            }
            HelpModalAction::JumpTop => {
                modal.scroll = 0;
            }
            HelpModalAction::JumpBottom => {
                modal.scroll = max_scroll;
            }
        }
        None
    }

    fn open_restart_ssh_confirm_for_terminal(&mut self, terminal_idx: usize) {
        let Some(term) = self.terminals.get(terminal_idx) else {
            return;
        };
        let Some(ctr) = self.container_for_terminal(term).cloned() else {
            self.terminal_switcher_modal = None;
            self.status_message =
                Some("Container is not running — cannot restart to toggle SSH.".into());
            return;
        };
        let current_ssh = self.terminal_ssh_enabled(term);
        let target_enable = !current_ssh;
        let entries = collect_suspended_sessions(
            &self.store,
            &[ctr],
            &self.all_sessions,
            &self.terminals,
            self.active_terminal_idx,
        );
        let Some(entry) = entries.into_iter().next() else {
            self.terminal_switcher_modal = None;
            self.status_message =
                Some("Cannot resolve workspace or tool info for this container.".into());
            return;
        };
        self.terminal_switcher_modal = None;
        self.lifecycle_modal = Some(LifecycleModal::RestartSshConfirm {
            terminal_idx,
            entry,
            target_enable,
        });
    }

    pub fn open_mounts_modal_for_workspace(&mut self, workspace: PathBuf) {
        let resolved = resolve_path(&workspace);
        let primary_workspace_name = self.store.unique_workspace_name(&resolved);
        let mounts = self.store.get_project_extra_mounts(&resolved);
        let running_count = self.running_containers_for_workspace(&resolved);
        let notice = if running_count > 0 {
            Some(format!(
                "Note: {running_count} running container(s) for this workspace — use F8/Ctrl+Q -> m (or Tab 2 -> m) to restart with new mounts."
            ))
        } else {
            None
        };
        self.mounts_modal = Some(MountsModal {
            primary_workspace: resolved,
            primary_workspace_name,
            target: MountsModalTarget::Workspace,
            mounts,
            selected: 1,
            notice,
            error: None,
        });
    }

    pub fn open_mounts_modal_for_container(
        &mut self,
        ctr: RunningContainer,
        terminal_idx: Option<usize>,
    ) {
        let entries = collect_suspended_sessions(
            &self.store,
            &[ctr],
            &self.all_sessions,
            &self.terminals,
            self.active_terminal_idx,
        );
        let Some(entry) = entries.into_iter().next() else {
            self.status_message =
                Some("Cannot resolve workspace or tool info for this container.".into());
            return;
        };
        let primary_workspace = resolve_path(&entry.workspace);
        let primary_workspace_name = entry
            .container_workspace_name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| entry.workspace_name.clone());
        let original_mounts = normalize_extra_mounts(&primary_workspace, &entry.extra_mounts);
        let mounts = original_mounts.clone();
        self.mounts_modal = Some(MountsModal {
            primary_workspace,
            primary_workspace_name,
            target: MountsModalTarget::LiveContainer {
                terminal_idx,
                entry: Box::new(entry),
                original_mounts,
            },
            mounts,
            selected: 1,
            notice: None,
            error: None,
        });
    }

    fn open_mounts_modal_for_terminal(&mut self, terminal_idx: usize) {
        let Some(term) = self.terminals.get(terminal_idx) else {
            return;
        };
        let Some(ctr) = self.container_for_terminal(term).cloned() else {
            self.terminal_switcher_modal = None;
            self.status_message =
                Some("Container is not running — cannot restart to modify mounts.".into());
            return;
        };
        self.terminal_switcher_modal = None;
        self.open_mounts_modal_for_container(ctr, Some(terminal_idx));
    }

    fn open_add_extra_mount_prompt(&mut self) {
        let (primary_ws, existing_paths): (PathBuf, Vec<PathBuf>) = match &self.mounts_modal {
            Some(modal) => (
                resolve_path(&modal.primary_workspace),
                modal
                    .mounts
                    .iter()
                    .map(|m| resolve_path(&m.host_path))
                    .collect(),
            ),
            None => (resolve_path(&self.active_workspace), Vec::new()),
        };

        let mut suggestions: Vec<PathBuf> = self
            .collect_dir_suggestions()
            .into_iter()
            .filter(|p| {
                let rp = resolve_path(p);
                rp != primary_ws && !existing_paths.contains(&rp)
            })
            .collect();
        // Also suggest sibling directories of primary workspace if suggestions are short
        if suggestions.len() < 8 {
            if let Some(parent) = primary_ws.parent() {
                if let Ok(entries) = std::fs::read_dir(parent) {
                    let mut siblings: Vec<PathBuf> = entries
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.is_dir())
                        .filter(|p| {
                            p.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| !n.starts_with('.'))
                        })
                        .map(|p| resolve_path(&p))
                        .filter(|rp| {
                            *rp != primary_ws
                                && !existing_paths.contains(rp)
                                && !suggestions.contains(rp)
                        })
                        .collect();
                    siblings.sort();
                    suggestions.extend(siblings.into_iter().take(8 - suggestions.len()));
                }
            }
        }

        let default_start = primary_ws
            .parent()
            .map(|p| self.store.format_display_path(p))
            .map(|mut s| {
                if !s.ends_with('/') {
                    s.push('/');
                }
                s
            })
            .unwrap_or_default();
        let (initial_input, suggestion_idx) = if let Some(first) = suggestions.first() {
            (self.store.format_display_path(first), Some(0))
        } else {
            (default_start, None)
        };

        self.dir_prompt_modal = Some(DirPromptModal {
            purpose: DirPromptPurpose::AddExtraMount,
            reason: "Pick or enter an extra host directory to bind-mount alongside the workspace:"
                .into(),
            input: initial_input,
            suggestions,
            suggestion_idx,
            confirm_create_path: None,
            hint: None,
            error: None,
            dir_picker: None,
        });
    }

    fn persist_workspace_mounts_from_modal(
        &mut self,
        primary_workspace: &std::path::Path,
        mounts: &[ExtraMount],
    ) -> Result<(), String> {
        self.store
            .set_project_extra_mounts(primary_workspace, mounts)
            .map_err(|e| format!("Failed to save extra mounts: {e}"))?;
        if resolve_path(primary_workspace) == resolve_path(&self.active_workspace) {
            self.active_extra_mounts = self.store.get_project_extra_mounts(&self.active_workspace);
        }
        self.recents = self.store.list_recents(&self.active_profile);
        Ok(())
    }

    fn trigger_mounts_apply_from_modal(&mut self, modal: MountsModal) {
        match modal.target {
            MountsModalTarget::Workspace => {
                if let Err(err) = self
                    .persist_workspace_mounts_from_modal(&modal.primary_workspace, &modal.mounts)
                {
                    self.status_message = Some(err);
                } else {
                    self.status_message = Some(format!(
                        "Saved {} extra mount(s) for {}.",
                        modal.mounts.len(),
                        self.store.format_display_path(&modal.primary_workspace)
                    ));
                }
            }
            MountsModalTarget::LiveContainer {
                terminal_idx,
                entry,
                original_mounts,
            } => {
                let next_mounts = normalize_extra_mounts(&modal.primary_workspace, &modal.mounts);
                let orig = normalize_extra_mounts(&modal.primary_workspace, &original_mounts);
                if next_mounts == orig {
                    self.status_message = Some("No mount changes to apply.".into());
                    return;
                }
                self.lifecycle_modal = Some(LifecycleModal::RestartMountsConfirm {
                    terminal_idx,
                    entry: *entry,
                    original_mounts: orig,
                    next_mounts,
                });
            }
        }
    }

    fn handle_mounts_modal_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let mut modal = self.mounts_modal.take()?;
        let Some(action) = resolve_binding(MOUNTS_MODAL_BINDINGS, key) else {
            self.mounts_modal = Some(modal);
            return None;
        };

        let total = modal.total_rows();
        match action {
            MountsModalAction::Close => {
                if modal.is_live() && modal.has_changes() {
                    self.status_message = Some("Cancelled mount changes.".into());
                }
                return None;
            }
            MountsModalAction::MoveUp => {
                modal.error = None;
                if total > 0 {
                    modal.selected = if modal.selected == 0 {
                        total - 1
                    } else {
                        modal.selected - 1
                    };
                }
            }
            MountsModalAction::MoveDown => {
                modal.error = None;
                if total > 0 {
                    modal.selected = (modal.selected + 1) % total;
                }
            }
            MountsModalAction::AddMount => {
                modal.error = None;
                self.mounts_modal = Some(modal);
                self.open_add_extra_mount_prompt();
                return None;
            }
            MountsModalAction::RemoveMount => {
                modal.error = None;
                if modal.selected == 0 {
                    modal.error = Some(
                        "Primary workspace cannot be unmounted (required to resume conversations)."
                            .into(),
                    );
                } else if modal.selected >= 1 && modal.selected <= modal.mounts.len() {
                    let removed = modal.mounts.remove(modal.selected - 1);
                    modal.clamp_selection();
                    if !modal.is_live() {
                        if let Err(err) = self.persist_workspace_mounts_from_modal(
                            &modal.primary_workspace,
                            &modal.mounts,
                        ) {
                            modal.error = Some(err);
                        } else {
                            self.status_message = Some(format!(
                                "Removed extra mount: {}",
                                self.store.format_display_path(&removed.host_path)
                            ));
                        }
                    }
                }
            }
            MountsModalAction::ToggleReadOnly => {
                modal.error = None;
                if modal.selected == 0 {
                    modal.error = Some("Primary workspace is always read-write and locked.".into());
                } else if modal.selected >= 1 && modal.selected <= modal.mounts.len() {
                    let idx = modal.selected - 1;
                    modal.mounts[idx].read_only = !modal.mounts[idx].read_only;
                    let ro = modal.mounts[idx].read_only;
                    let disp = self.store.format_display_path(&modal.mounts[idx].host_path);
                    modal.clamp_selection();
                    if !modal.is_live() {
                        if let Err(err) = self.persist_workspace_mounts_from_modal(
                            &modal.primary_workspace,
                            &modal.mounts,
                        ) {
                            modal.error = Some(err);
                        } else {
                            self.status_message = Some(format!(
                                "Mount {disp} set to {}.",
                                if ro {
                                    "read-only (ro)"
                                } else {
                                    "read-write (rw)"
                                }
                            ));
                        }
                    }
                }
            }
            MountsModalAction::Apply => {
                modal.error = None;
                if modal.is_live() {
                    if modal.has_changes() {
                        self.trigger_mounts_apply_from_modal(modal);
                        return None;
                    }
                    modal.error = Some(
                        "No changes yet — press 'a' to add, 'd' to remove, or 'r' to toggle ro/rw."
                            .into(),
                    );
                } else {
                    self.trigger_mounts_apply_from_modal(modal);
                    return None;
                }
            }
            MountsModalAction::Activate => {
                modal.error = None;
                if modal.selected == 0 {
                    modal.error = Some(
                        "Primary workspace is locked — cannot be unmounted or changed.".into(),
                    );
                } else if modal.selected == modal.add_row_index() {
                    self.mounts_modal = Some(modal);
                    self.open_add_extra_mount_prompt();
                    return None;
                } else if modal.apply_row_index() == Some(modal.selected) {
                    self.trigger_mounts_apply_from_modal(modal);
                    return None;
                } else if modal.selected >= 1 && modal.selected <= modal.mounts.len() {
                    let idx = modal.selected - 1;
                    modal.mounts[idx].read_only = !modal.mounts[idx].read_only;
                    modal.clamp_selection();
                    if !modal.is_live() {
                        if let Err(err) = self.persist_workspace_mounts_from_modal(
                            &modal.primary_workspace,
                            &modal.mounts,
                        ) {
                            modal.error = Some(err);
                        }
                    }
                }
            }
        }

        self.mounts_modal = Some(modal);
        None
    }

    fn attach_effect_for_session(&self, sess: &AiSession) -> Option<UiEffect> {
        let container = sess.live_container.as_ref()?;
        let ws_disp = sess.display_workspace_full(&self.store);
        let ws_short = ws_disp
            .rsplit(['/', '\\'])
            .find(|p| !p.is_empty())
            .unwrap_or("ws");
        Some(UiEffect::Attach {
            container_id: container.id.clone(),
            tmux_session: None,
            label: format!("{}:{ws_short}", sess.tool.badge().to_ascii_lowercase()),
            workspace_display: ws_disp,
            profile: sess.profile.clone(),
        })
    }

    pub fn open_terminal_for_container(
        &mut self,
        container_id: String,
        tmux_session: Option<String>,
        label: String,
        workspace_display: String,
        profile: String,
    ) {
        // Focus existing non-exited terminal tab if already attached to this container
        if let Some(existing_idx) = self.terminals.iter().position(|t| {
            !t.is_exited()
                && (t.container_id == container_id
                    || t.container_id.starts_with(&container_id)
                    || container_id.starts_with(&t.container_id))
        }) {
            self.active_terminal_idx = existing_idx;
            self.switch_tab(Tab::Terminal);
            self.status_message = Some(format!("Focused active terminal '{label}'."));
            return;
        }

        let (rows, cols) = self.terminal_viewport;
        let id = self.next_terminal_id;
        match EmbeddedTerminal::spawn_docker_attach(
            id,
            container_id.clone(),
            label.clone(),
            workspace_display,
            profile,
            tmux_session,
            rows,
            cols,
        ) {
            Ok(term) => {
                self.next_terminal_id += 1;
                self.terminals.push(term);
                self.active_terminal_idx = self.terminals.len() - 1;
                self.switch_tab(Tab::Terminal);
                self.status_message = Some(format!(
                    "Attached '{}' inside Tab 4 (Ctrl+\\ or F12: back to Manager).",
                    label
                ));
            }
            Err(e) => {
                self.status_message = Some(format!("Failed to attach embedded terminal: {e}"));
            }
        }
    }

    /// Polls open embedded PTY sessions for exit; clean exit (e.g. `Ctrl+B d` detach) auto-closes the tab.
    pub fn poll_terminals(&mut self) -> bool {
        let mut any_exited = false;
        let mut i = 0;
        while i < self.terminals.len() {
            if self.terminals[i].poll_exit() {
                any_exited = true;
                if self.terminals[i].exit_code == Some(0) {
                    let removed = self.terminals.remove(i);
                    self.clamp_terminal_indices();
                    self.status_message =
                        Some(format!("Terminal '{}' detached/ended.", removed.label));
                    continue;
                }
            }
            i += 1;
        }
        any_exited
    }

    pub fn resize_active_terminal(&mut self, frame_width: u16, frame_height: u16) {
        let rows = frame_height.saturating_sub(TAB4_CHROME_ROWS).max(4);
        let cols = frame_width.max(20);
        self.terminal_viewport = (rows, cols);
        for term in &mut self.terminals {
            term.resize(rows, cols);
        }
    }

    fn handle_launch_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let action = resolve_binding(LAUNCH_BINDINGS, key)?;
        let items = self.launch_items();
        let len = items.len();
        match action {
            LaunchKeyAction::MoveUp => {
                if len > 0 {
                    self.launch_selected = if self.launch_selected == 0 {
                        len - 1
                    } else {
                        self.launch_selected - 1
                    };
                }
            }
            LaunchKeyAction::MoveDown => {
                if len > 0 {
                    self.launch_selected = (self.launch_selected + 1) % len;
                }
            }
            LaunchKeyAction::ToggleSessionMode => {
                self.options.launch_session_mode = self.options.launch_session_mode.toggle();
                let _ = self.store.save_options(&self.options);
                self.status_message = Some(format!(
                    "Tab 1 launch mode: {}",
                    self.options.launch_session_mode.short_label()
                ));
            }
            LaunchKeyAction::SelectWorkspace => {
                self.open_select_workspace_modal();
            }
            LaunchKeyAction::ManageMounts => {
                let ws = self.active_workspace.clone();
                self.open_mounts_modal_for_workspace(ws);
            }
            LaunchKeyAction::SelectProfile => {
                self.open_profile_picker_modal();
            }
            LaunchKeyAction::ToggleSsh => {
                let next = !self.ssh_enabled;
                if let Err(e) = self
                    .store
                    .set_project_ssh_agent(&self.active_workspace, next)
                {
                    self.status_message = Some(format!("Failed to update SSH setting: {e}"));
                } else {
                    self.ssh_enabled = next;
                    self.status_message = Some(format!(
                        "Project SSH Agent {}",
                        if next { "enabled" } else { "disabled" }
                    ));
                }
            }
            LaunchKeyAction::ToggleHooks => {
                let prof = self.active_profile.clone();
                self.toggle_hooks_for_profile(&prof);
                return Some(UiEffect::TriggerRefresh {
                    include_images: false,
                });
            }
            LaunchKeyAction::Run => {
                if let Some(item) = items.get(self.launch_selected) {
                    match &item.action {
                        LaunchAction::Launch(tool) => {
                            return Some(UiEffect::Launch(LaunchOptions {
                                tool: *tool,
                                workspace: self.active_workspace.clone(),
                                profile: self.active_profile.clone(),
                                resume_session_id: None,
                                start_mode: self.options.launch_session_mode,
                                ssh_agent_enabled: self.ssh_enabled,
                                container_workspace_name: None,
                                extra_mounts: self.active_extra_mounts.clone(),
                            }));
                        }
                        LaunchAction::SelectWorkspace => {
                            self.open_select_workspace_modal();
                        }
                        LaunchAction::ManageMounts => {
                            let ws = self.active_workspace.clone();
                            self.open_mounts_modal_for_workspace(ws);
                        }
                        LaunchAction::SelectProfile => {
                            self.open_profile_picker_modal();
                        }
                        LaunchAction::BuildImages => {
                            self.open_build_or_log();
                        }
                        LaunchAction::OpenSessions => {
                            self.tab = Tab::Sessions;
                        }
                    }
                }
            }
        }
        None
    }

    fn handle_sessions_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let action = resolve_binding(SESSIONS_BINDINGS, key)?;
        let len = self.session_rows().len();
        match action {
            SessionsKeyAction::MoveUp => {
                if len > 0 {
                    self.sessions_selected = if self.sessions_selected == 0 {
                        len - 1
                    } else {
                        self.sessions_selected - 1
                    };
                }
            }
            SessionsKeyAction::MoveDown => {
                if len > 0 {
                    self.sessions_selected = (self.sessions_selected + 1) % len;
                }
            }
            SessionsKeyAction::CycleGrouping => {
                let prev_session = self
                    .selected_session()
                    .map(|s| SessionSelectionKey::Session(s.tool, s.session_id.clone()));
                self.session_group_by = self.session_group_by.next();
                self.sessions_selected = 0;
                if let Some(sel) = prev_session {
                    self.restore_session_selection_key(&sel);
                }
                self.clamp_selections();
                self.status_message = Some(format!(
                    "Sessions grouping: {}",
                    self.session_group_by.label()
                ));
            }
            SessionsKeyAction::FoldAll => {
                if self.session_group_by == SessionGroupBy::Flat {
                    self.status_message =
                        Some("Currently in Flat view — press 'g' to group sessions.".into());
                    return None;
                }
                let all_keys = {
                    let filtered = self.filtered_sessions();
                    all_session_group_keys(&filtered, &self.store, self.session_group_by)
                };
                if all_keys.is_empty() {
                    return None;
                }
                let current_group_key = {
                    let rows = self.session_rows();
                    match rows.get(self.sessions_selected) {
                        Some(SessionRow::GroupHeader { key, .. }) => Some(key.clone()),
                        Some(SessionRow::Session(_)) => {
                            parent_session_header_index(&rows, self.sessions_selected).and_then(
                                |h_idx| match rows.get(h_idx) {
                                    Some(SessionRow::GroupHeader { key, .. }) => Some(key.clone()),
                                    _ => None,
                                },
                            )
                        }
                        None => None,
                    }
                };
                let all_collapsed = {
                    let set = self
                        .collapsed_session_groups
                        .entry(self.session_group_by)
                        .or_default();
                    all_keys.iter().all(|k| set.contains(k))
                };
                if all_collapsed {
                    self.collapsed_session_groups
                        .entry(self.session_group_by)
                        .or_default()
                        .clear();
                    self.status_message = Some("Expanded all session groups.".into());
                } else {
                    let set = self
                        .collapsed_session_groups
                        .entry(self.session_group_by)
                        .or_default();
                    for k in all_keys {
                        set.insert(k);
                    }
                    self.status_message = Some("Collapsed all session groups.".into());
                }
                if let Some(gk) = current_group_key {
                    self.restore_session_selection_key(&SessionSelectionKey::Group(gk));
                }
                self.clamp_selections();
            }
            SessionsKeyAction::ToggleGroup => {
                let header_key = {
                    let rows = self.session_rows();
                    match rows.get(self.sessions_selected) {
                        Some(SessionRow::GroupHeader { key, .. }) => Some(key.clone()),
                        _ => None,
                    }
                };
                if let Some(key) = header_key {
                    self.toggle_session_group_collapse(&key, None);
                    self.clamp_selections();
                }
            }
            SessionsKeyAction::CollapseOrParent => {
                let action = {
                    let rows = self.session_rows();
                    match rows.get(self.sessions_selected) {
                        Some(SessionRow::GroupHeader { key, collapsed, .. }) => {
                            if !collapsed {
                                Some(Ok(key.clone()))
                            } else {
                                None
                            }
                        }
                        Some(SessionRow::Session(_)) => {
                            parent_session_header_index(&rows, self.sessions_selected).map(Err)
                        }
                        None => None,
                    }
                };
                match action {
                    Some(Ok(key)) => {
                        self.toggle_session_group_collapse(&key, Some(true));
                        self.clamp_selections();
                    }
                    Some(Err(parent_idx)) => {
                        self.sessions_selected = parent_idx;
                    }
                    None => {}
                }
            }
            SessionsKeyAction::ExpandGroup => {
                let header_key = {
                    let rows = self.session_rows();
                    match rows.get(self.sessions_selected) {
                        Some(SessionRow::GroupHeader { key, collapsed, .. }) if *collapsed => {
                            Some(key.clone())
                        }
                        _ => None,
                    }
                };
                if let Some(key) = header_key {
                    self.toggle_session_group_collapse(&key, Some(false));
                    self.clamp_selections();
                }
            }
            SessionsKeyAction::StartSearch => {
                self.session_search_active = true;
                self.status_message = Some(
                    "Search sessions: type to filter, ↑/↓ navigate, Enter lock, Esc clear.".into(),
                );
            }
            SessionsKeyAction::ToggleProjectScope => {
                if self.session_project_scope.take().is_some() {
                    self.sessions_selected = 0;
                    self.clamp_selections();
                    self.status_message = Some("Cleared project scope filter.".into());
                } else {
                    let scope = {
                        let rows = self.session_rows();
                        match rows.get(self.sessions_selected) {
                            Some(SessionRow::Session(s)) => Some(ProjectScope {
                                path: s.host_workspace.as_deref().map(resolve_path),
                                workspace_name: s.workspace_name.clone(),
                                display_name: s.display_workspace_full(&self.store),
                            }),
                            Some(SessionRow::GroupHeader { key, title, .. })
                                if self.session_group_by == SessionGroupBy::Workspace =>
                            {
                                let filtered = self.filtered_sessions();
                                filtered
                                    .into_iter()
                                    .find(|s| s.display_workspace_full(&self.store) == *key)
                                    .map(|s| ProjectScope {
                                        path: s.host_workspace.as_deref().map(resolve_path),
                                        workspace_name: s.workspace_name.clone(),
                                        display_name: s.display_workspace_full(&self.store),
                                    })
                                    .or_else(|| {
                                        Some(ProjectScope {
                                            path: None,
                                            workspace_name: String::new(),
                                            display_name: title.clone(),
                                        })
                                    })
                            }
                            _ => None,
                        }
                    };
                    if let Some(sc) = scope {
                        self.scope_sessions_to_project(sc, false);
                    } else {
                        self.status_message =
                            Some("Select a session or workspace group to scope by project.".into());
                    }
                }
            }
            SessionsKeyAction::CycleStatusFilter => {
                self.session_filter = self.session_filter.next();
                self.sessions_selected = 0;
                self.status_message = Some(format!("Filter: {}", self.session_filter.label()));
            }
            SessionsKeyAction::CycleToolFilter => {
                self.tool_filter = SessionTool::cycle_filter(self.tool_filter);
                self.sessions_selected = 0;
                self.status_message = Some(format!(
                    "Tool filter: {}",
                    SessionTool::filter_label(self.tool_filter)
                ));
            }
            SessionsKeyAction::ToggleHooks => {
                let target_profile = {
                    let rows = self.session_rows();
                    match rows.get(self.sessions_selected) {
                        Some(SessionRow::Session(s)) => s.profile.clone(),
                        Some(SessionRow::GroupHeader { key, .. })
                            if self.session_group_by == SessionGroupBy::Profile =>
                        {
                            key.clone()
                        }
                        _ => self.active_profile.clone(),
                    }
                };
                self.toggle_hooks_for_profile(&target_profile);
                return Some(UiEffect::TriggerRefresh {
                    include_images: false,
                });
            }
            SessionsKeyAction::AttachLive => {
                let selected = self.selected_session().cloned();
                if let Some(sess) = selected {
                    if let Some(effect) = self.attach_effect_for_session(&sess) {
                        return Some(effect);
                    }
                    self.status_message = Some(
                        "Session has no running container. Press Enter to resume it in Docker."
                            .into(),
                    );
                }
            }
            SessionsKeyAction::StopLive => {
                let selected = self.selected_session().cloned();
                if let Some(sess) = selected {
                    if let Some(container) = sess.live_container {
                        self.status_message =
                            Some(format!("Stopping container {}...", container.id));
                        return Some(UiEffect::StopContainer(container.id));
                    } else {
                        self.status_message = Some("Selected session is not running.".into());
                    }
                }
            }
            SessionsKeyAction::ManageMounts => {
                if let Some(sess) = self.selected_session().cloned() {
                    if let Some(ctr) = sess.live_container {
                        let term_idx = self.terminals.iter().position(|t| {
                            !t.is_exited() && container_id_matches(&t.container_id, &ctr.id)
                        });
                        self.open_mounts_modal_for_container(ctr, term_idx);
                    } else if let Some(ws) = sess.host_workspace {
                        self.open_mounts_modal_for_workspace(ws);
                    } else {
                        self.status_message = Some(
                            "Selected session has no resolved host workspace directory.".into(),
                        );
                    }
                } else {
                    self.status_message = Some(
                        "Highlight a session row, then press 'm' to manage mounted directories."
                            .into(),
                    );
                }
            }
            SessionsKeyAction::ResumeInDir => {
                let selected = self.selected_session().cloned();
                if let Some(sess) = selected {
                    if sess.state_source == StateSource::Container {
                        self.status_message = Some(
                            "Live container has no recorded session ID yet. Press 'a' to attach."
                                .into(),
                        );
                        return None;
                    }
                    let tool = sess.tool.default_launch_tool();
                    self.open_resume_in_dir_modal(
                        &sess,
                        tool,
                        "Pick or enter a host directory to continue this session in:".into(),
                    );
                }
            }
            SessionsKeyAction::OpenOrToggle
            | SessionsKeyAction::ResumeAuto
            | SessionsKeyAction::ResumeDangerous => {
                // Pressing Enter on a GroupHeader toggles collapse/expand
                if action == SessionsKeyAction::OpenOrToggle {
                    let header_key = {
                        let rows = self.session_rows();
                        match rows.get(self.sessions_selected) {
                            Some(SessionRow::GroupHeader { key, .. }) => Some(key.clone()),
                            _ => None,
                        }
                    };
                    if let Some(hk) = header_key {
                        self.toggle_session_group_collapse(&hk, None);
                        self.clamp_selections();
                        return None;
                    }
                }

                let selected = self.selected_session().cloned();
                if let Some(sess) = selected {
                    if action == SessionsKeyAction::OpenOrToggle {
                        if let Some(effect) = self.attach_effect_for_session(&sess) {
                            return Some(effect);
                        }
                    }

                    let tool = match action {
                        SessionsKeyAction::ResumeAuto => {
                            if sess.tool != SessionTool::Claude {
                                self.status_message = Some(format!(
                                    "Auto Mode ('A') is Claude-only. Press Enter to resume this {} session.",
                                    sess.tool.display_name()
                                ));
                                return None;
                            }
                            Tool::ClaudeAuto
                        }
                        SessionsKeyAction::ResumeDangerous => {
                            if sess.tool != SessionTool::Claude {
                                self.status_message = Some(format!(
                                    "Dangerous Mode ('D') is Claude-only. Press Enter to resume this {} session.",
                                    sess.tool.display_name()
                                ));
                                return None;
                            }
                            Tool::ClaudeDangerous
                        }
                        _ => sess.tool.default_launch_tool(),
                    };

                    let resolved_existing = sess.host_workspace.as_ref().filter(|p| p.is_dir());
                    let Some(ws) = resolved_existing.cloned() else {
                        let missing_label = sess.display_workspace_full(&self.store);
                        self.open_resume_in_dir_modal(
                            &sess,
                            tool,
                            format!(
                                "Host dir '{missing_label}' is missing — pick or enter a directory to continue in:"
                            ),
                        );
                        return None;
                    };

                    let ssh_enabled = self.store.should_mount_ssh_agent(&ws);
                    let extra_mounts = self.store.get_project_extra_mounts(&ws);
                    let container_workspace_name = sess.container_workspace_mount_name();
                    let resume_id = if sess.state_source == StateSource::Container {
                        None
                    } else {
                        Some(sess.session_id)
                    };
                    return Some(UiEffect::Launch(LaunchOptions {
                        tool,
                        workspace: ws,
                        profile: sess.profile,
                        resume_session_id: resume_id,
                        start_mode: SessionStartMode::New,
                        ssh_agent_enabled: ssh_enabled,
                        container_workspace_name,
                        extra_mounts,
                    }));
                }
            }
        }
        None
    }

    fn collect_dir_suggestions(&self) -> Vec<PathBuf> {
        let mut suggestions: Vec<PathBuf> = Vec::new();
        if self.active_workspace.is_dir() {
            suggestions.push(self.active_workspace.clone());
        }
        for recent in &self.recents {
            if recent.path.is_dir() && !suggestions.contains(&recent.path) {
                suggestions.push(recent.path.clone());
            }
        }
        suggestions
    }

    fn open_select_workspace_modal(&mut self) {
        let suggestions = self.collect_dir_suggestions();
        let initial_input = suggestions
            .first()
            .map(|p| self.store.format_display_path(p))
            .unwrap_or_else(|| self.store.format_display_path(&self.active_workspace));
        let suggestion_idx = if suggestions.is_empty() {
            None
        } else {
            Some(0)
        };

        self.dir_prompt_modal = Some(DirPromptModal {
            purpose: DirPromptPurpose::SelectWorkspace,
            reason: "Open an existing folder or type a new path to create a workspace:".into(),
            input: initial_input,
            suggestions,
            suggestion_idx,
            confirm_create_path: None,
            hint: None,
            error: None,
            dir_picker: None,
        });
    }

    fn open_resume_in_dir_modal(&mut self, sess: &AiSession, tool: Tool, reason: String) {
        let suggestions = self.collect_dir_suggestions();
        let initial_input = suggestions
            .first()
            .map(|p| self.store.format_display_path(p))
            .unwrap_or_else(|| self.store.format_display_path(&self.active_workspace));
        let suggestion_idx = if suggestions.is_empty() {
            None
        } else {
            Some(0)
        };

        self.dir_prompt_modal = Some(DirPromptModal {
            purpose: DirPromptPurpose::ResumeSession {
                tool,
                session_tool: sess.tool,
                session_id: sess.session_id.clone(),
                session_name: sess.display_session_name(),
                profile: sess.profile.clone(),
                container_workspace_name: sess.container_workspace_mount_name(),
            },
            reason,
            input: initial_input,
            suggestions,
            suggestion_idx,
            confirm_create_path: None,
            hint: None,
            error: None,
            dir_picker: None,
        });
    }

    fn open_build_or_log(&mut self) {
        if let Some(build) = &mut self.active_build {
            build.visible = true;
            return;
        }
        self.open_build_modal(true, 0);
    }

    fn open_build_modal(&mut self, no_cache: bool, selected: usize) {
        let repo_dir = resolve_repo_dir(&self.store, None);
        if let Some(ref dir) = repo_dir {
            let _ = self.store.set_saved_repo_dir(dir);
        }
        self.build_modal = Some(BuildModal {
            selected: selected.min(BUILDABLE_TOOLS.len()),
            no_cache,
            repo_dir,
            error: None,
        });
    }

    fn open_select_repo_dir_modal(&mut self, no_cache: bool, selected: usize) {
        let suggestions = self.collect_dir_suggestions();
        let initial_input = resolve_repo_dir(&self.store, None)
            .map(|p| self.store.format_display_path(&p))
            .unwrap_or_else(|| self.store.format_display_path(&self.active_workspace));

        self.dir_prompt_modal = Some(DirPromptModal {
            purpose: DirPromptPurpose::SelectRepoDir { no_cache, selected },
            reason: "Select the ai-cli-in-docker repository containing Dockerfile.claude:".into(),
            input: initial_input,
            suggestions,
            suggestion_idx: None,
            confirm_create_path: None,
            hint: None,
            error: None,
            dir_picker: None,
        });
    }

    pub fn start_build(&mut self, repo_dir: PathBuf, targets: Vec<Tool>, no_cache: bool) {
        let Some(&first_tool) = targets.first() else {
            return;
        };
        let _ = self.store.set_saved_repo_dir(&repo_dir);
        let runner = BuildRunner::spawn(repo_dir.clone(), targets.clone(), no_cache);
        self.active_build = Some(ActiveBuild {
            targets,
            current_index: 0,
            current_tool: first_tool,
            no_cache,
            repo_dir,
            lines: vec!["Starting docker build...".to_string()],
            scroll_from_bottom: 0,
            visible: true,
            finished: None,
            runner: Some(runner),
        });
    }

    /// Drains streaming `BuildEvent`s from the background child build process.
    /// Returns `true` when all targets finish so the caller can refresh Docker image statuses.
    pub fn drain_build_events(&mut self) -> bool {
        let mut completed = false;
        let mut pending = Vec::new();
        if let Some(build) = &self.active_build {
            if let Some(runner) = &build.runner {
                while let Some(ev) = runner.try_recv() {
                    pending.push(ev);
                }
            }
        }
        if pending.is_empty() {
            return false;
        }
        let mut finish_msg: Option<String> = None;
        if let Some(build) = &mut self.active_build {
            for ev in pending {
                if build.apply_event(ev) {
                    completed = true;
                    if let Some(outcome) = &build.finished {
                        finish_msg = Some(if outcome.cancelled {
                            "Docker build cancelled.".to_string()
                        } else if outcome.failed.is_empty() {
                            format!(
                                "Docker build succeeded ({} image(s) rebuilt).",
                                outcome.succeeded.len()
                            )
                        } else {
                            format!(
                                "Docker build finished: {} succeeded, {} failed (press 'b' for log).",
                                outcome.succeeded.len(),
                                outcome.failed.len()
                            )
                        });
                    }
                }
            }
        }
        if let Some(msg) = finish_msg {
            self.status_message = Some(msg);
        }
        completed
    }

    fn handle_build_modal_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let mut modal = self.build_modal.take()?;
        let total = BUILDABLE_TOOLS.len() + 1; // 4 tools + "Build All Images"
        if let Some(action) = resolve_binding(BUILD_PICKER_BINDINGS, key) {
            match action {
                BuildPickerAction::Close => {
                    return None;
                }
                BuildPickerAction::MoveUp => {
                    modal.selected = if modal.selected == 0 {
                        total - 1
                    } else {
                        modal.selected - 1
                    };
                    modal.error = None;
                }
                BuildPickerAction::MoveDown => {
                    modal.selected = (modal.selected + 1) % total;
                    modal.error = None;
                }
                BuildPickerAction::ToggleNoCache => {
                    modal.no_cache = !modal.no_cache;
                    modal.error = None;
                }
                BuildPickerAction::ChangeRepoDir => {
                    self.open_select_repo_dir_modal(modal.no_cache, modal.selected);
                    return None;
                }
                BuildPickerAction::StartBuild => {
                    let Some(repo_dir) = modal.repo_dir.clone().filter(|p| is_valid_repo_dir(p))
                    else {
                        modal.error = Some(
                            "Repository directory with Dockerfile.claude not found — press 'd' to select it."
                                .into(),
                        );
                        self.build_modal = Some(modal);
                        return None;
                    };
                    let targets = if modal.selected >= BUILDABLE_TOOLS.len() {
                        BUILDABLE_TOOLS.to_vec()
                    } else {
                        vec![BUILDABLE_TOOLS[modal.selected]]
                    };
                    self.start_build(repo_dir, targets, modal.no_cache);
                    return None;
                }
            }
        }
        self.build_modal = Some(modal);
        None
    }

    pub fn open_options_modal(&mut self) {
        self.saved_snapshot = self.store.load_suspended_snapshot();
        self.options_modal = Some(OptionsModal { selected: 0 });
    }

    pub fn request_quit(&mut self) {
        if self.options.quit_behavior == QuitBehavior::KeepRunning {
            self.should_quit = true;
            return;
        }
        let containers = if !self.running_containers.is_empty() || self.initial_load_done {
            self.running_containers.clone()
        } else {
            list_running_containers()
        };
        if containers.is_empty() {
            self.should_quit = true;
            return;
        }
        match self.options.quit_behavior {
            QuitBehavior::KeepRunning => {
                self.should_quit = true;
            }
            QuitBehavior::StopAndSave => {
                let entries = collect_suspended_sessions(
                    &self.store,
                    &containers,
                    &self.all_sessions,
                    &self.terminals,
                    self.active_terminal_idx,
                );
                if entries.is_empty() {
                    self.begin_stop_without_save(&containers);
                } else {
                    self.begin_suspend_and_quit(entries);
                }
            }
            QuitBehavior::StopNoSave => {
                self.begin_stop_without_save(&containers);
            }
        }
    }

    pub fn begin_stop_without_save(&mut self, containers: &[RunningContainer]) {
        let targets = suspend_targets_from_containers(containers);
        self.start_stopping_targets(targets, false);
    }

    pub fn begin_suspend_and_quit(&mut self, entries: Vec<SuspendedSession>) {
        if entries.is_empty() {
            self.should_quit = true;
            return;
        }
        let now_epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let snap = SuspendedSnapshot {
            saved_at_epoch: now_epoch,
            sessions: entries.clone(),
        };
        if let Err(e) = self.store.save_suspended_snapshot(&snap) {
            self.status_message = Some(format!("Failed to save suspended snapshot: {e}"));
            return;
        }
        self.saved_snapshot = Some(snap);
        let targets: Vec<SuspendTarget> = entries
            .into_iter()
            .map(|e| SuspendTarget {
                container_id: e.container_id,
                label: format!("{}:{}", e.tool_id, e.workspace_name),
            })
            .collect();
        self.start_stopping_targets(targets, true);
    }

    fn start_stopping_targets(&mut self, targets: Vec<SuspendTarget>, saving: bool) {
        if targets.is_empty() {
            self.should_quit = true;
            return;
        }
        let total = targets.len();
        let current_label = targets.first().map(|t| t.label.clone()).unwrap_or_default();
        let rx = start_suspend_job(targets);
        self.options_modal = None;
        self.help_modal = None;
        self.lifecycle_modal = Some(LifecycleModal::Suspending {
            total,
            completed: 0,
            current_label,
            saving,
            errors: Vec::new(),
            finished: false,
            receiver: Some(rx),
        });
    }

    pub fn check_startup_restore(&mut self) {
        let Some(snap) = self.store.load_suspended_snapshot() else {
            return;
        };
        self.saved_snapshot = Some(snap.clone());
        if self.options.auto_restore_on_launch {
            self.begin_restore_snapshot(snap);
        } else {
            self.lifecycle_modal = Some(LifecycleModal::RestorePrompt {
                snapshot: snap,
                selected: 0,
            });
        }
    }

    pub fn begin_restore_snapshot(&mut self, snap: SuspendedSnapshot) {
        if snap.sessions.is_empty() {
            let _ = self.store.clear_suspended_snapshot();
            self.saved_snapshot = None;
            return;
        }
        let total = snap.sessions.len();
        let current_label = snap
            .sessions
            .first()
            .map(|e| format!("{}:{}", e.tool_id, e.workspace_name))
            .unwrap_or_default();
        let (rows, cols) = self.terminal_viewport;
        let rx = start_restore_job(self.store.clone(), snap.sessions.clone(), rows, cols);
        self.options_modal = None;
        self.lifecycle_modal = Some(LifecycleModal::Restoring {
            total,
            completed: 0,
            current_label,
            remaining: snap.sessions,
            failed_entries: Vec::new(),
            saved_at_epoch: snap.saved_at_epoch,
            opened_terminals: 0,
            active_terminal_target: None,
            errors: Vec::new(),
            docker_unavailable: false,
            finished: false,
            receiver: Some(rx),
        });
    }

    pub fn drain_lifecycle_events(&mut self) -> bool {
        let mut refresh_needed = false;
        let Some(mut modal) = self.lifecycle_modal.take() else {
            return false;
        };

        match &mut modal {
            LifecycleModal::Suspending {
                completed,
                current_label,
                errors,
                finished,
                receiver,
                ..
            } => {
                let mut quit_after = false;
                if let Some(rx) = receiver.as_ref() {
                    while let Ok(ev) = rx.try_recv() {
                        match ev {
                            SuspendEvent::Progress {
                                completed: done,
                                current_label: lbl,
                                ..
                            } => {
                                *completed = done;
                                *current_label = lbl;
                            }
                            SuspendEvent::Done { errors: errs } => {
                                *errors = errs;
                                *finished = true;
                                refresh_needed = true;
                                if errors.is_empty() {
                                    quit_after = true;
                                }
                            }
                        }
                    }
                }
                if *finished {
                    *receiver = None;
                }
                if quit_after {
                    self.terminals.clear();
                    self.should_quit = true;
                    return false;
                }
                self.lifecycle_modal = Some(modal);
            }
            LifecycleModal::Restoring {
                completed,
                current_label,
                remaining,
                failed_entries,
                saved_at_epoch,
                opened_terminals,
                active_terminal_target,
                errors,
                docker_unavailable,
                finished,
                receiver,
                total,
            } => {
                let mut auto_close = false;
                let mut to_attach: Vec<(SuspendedSession, String)> = Vec::new();
                let mut focus_cid: Option<String> = None;

                if let Some(rx) = receiver.as_ref() {
                    while let Ok(ev) = rx.try_recv() {
                        match ev {
                            RestoreEvent::DockerUnavailable => {
                                *docker_unavailable = true;
                                *finished = true;
                                errors.push(
                                    "Docker daemon is not available yet — suspended sessions kept on disk."
                                        .into(),
                                );
                            }
                            RestoreEvent::EntryDone {
                                completed: done,
                                session,
                                container_id,
                            } => {
                                let session = *session;
                                *completed = done;
                                *current_label =
                                    format!("{}:{}", session.tool_id, session.workspace_name);
                                remaining.retain(|s| s.container_id != session.container_id);
                                match container_id {
                                    Ok(cid) => {
                                        refresh_needed = true;
                                        if session.was_active_terminal {
                                            *active_terminal_target = Some(cid.clone());
                                        }
                                        if self.options.reopen_terminals_on_restore
                                            && session.was_attached_in_terminal
                                        {
                                            to_attach.push((session, cid));
                                        }
                                    }
                                    Err(err) => {
                                        let label = format!(
                                            "{}:{}: {err}",
                                            session.tool_id, session.workspace_name
                                        );
                                        errors.push(label);
                                        failed_entries.push(session);
                                    }
                                }
                                let mut still_saved = failed_entries.clone();
                                still_saved.extend(remaining.iter().cloned());
                                if still_saved.is_empty() {
                                    let _ = self.store.clear_suspended_snapshot();
                                    self.saved_snapshot = None;
                                } else {
                                    let updated = SuspendedSnapshot {
                                        saved_at_epoch: *saved_at_epoch,
                                        sessions: still_saved,
                                    };
                                    let _ = self.store.save_suspended_snapshot(&updated);
                                    self.saved_snapshot = Some(updated);
                                }
                            }
                            RestoreEvent::Finished => {
                                *finished = true;
                                refresh_needed = true;
                                if errors.is_empty() && !*docker_unavailable {
                                    auto_close = true;
                                    focus_cid = active_terminal_target.clone();
                                }
                            }
                        }
                    }
                }

                for (sess, cid) in to_attach {
                    let ws_disp = self.store.format_display_path(&sess.workspace);
                    let label = format!("{}:{}", sess.tool_id, sess.workspace_name);
                    self.open_terminal_for_container(cid, None, label, ws_disp, sess.profile);
                    *opened_terminals += 1;
                }

                if let Some(target_cid) = focus_cid {
                    if let Some(idx) = self
                        .terminals
                        .iter()
                        .position(|t| container_id_matches(&t.container_id, &target_cid))
                    {
                        self.active_terminal_idx = idx;
                    }
                }

                if *finished {
                    *receiver = None;
                }
                if auto_close {
                    self.status_message = Some(format!(
                        "Restored {total} suspended session(s){}.",
                        if *opened_terminals > 0 {
                            format!(" ({} attached in Tab 4)", *opened_terminals)
                        } else {
                            String::new()
                        }
                    ));
                } else {
                    self.lifecycle_modal = Some(modal);
                }
            }
            LifecycleModal::RestorePrompt { .. }
            | LifecycleModal::RestartSshConfirm { .. }
            | LifecycleModal::RestartMountsConfirm { .. } => {
                self.lifecycle_modal = Some(modal);
            }
            LifecycleModal::RestartingSsh {
                terminal_idx,
                label,
                target_enable,
                step,
                error,
                finished,
                receiver,
            } => {
                let mut auto_close = false;
                let mut attach_result: Option<(SuspendedSession, String)> = None;
                if let Some(rx) = receiver.as_ref() {
                    while let Ok(ev) = rx.try_recv() {
                        match ev {
                            RestartSshEvent::Step(msg) => {
                                *step = msg;
                            }
                            RestartSshEvent::Done { entry, result } => {
                                *finished = true;
                                refresh_needed = true;
                                match result {
                                    Ok(new_cid) => {
                                        attach_result = Some((*entry, new_cid));
                                    }
                                    Err(err) => {
                                        *error = Some(err);
                                    }
                                }
                            }
                        }
                    }
                }
                if *finished {
                    *receiver = None;
                }
                if let Some((entry, new_cid)) = attach_result {
                    let ws_disp = self.store.format_display_path(&entry.workspace);
                    let existing_label = self
                        .terminals
                        .get(*terminal_idx)
                        .map(|t| t.label.clone())
                        .unwrap_or_else(|| label.clone());
                    let (rows, cols) = self.terminal_viewport;
                    let id = self.next_terminal_id;
                    match crate::tui::terminal::EmbeddedTerminal::spawn_docker_attach(
                        id,
                        new_cid.clone(),
                        existing_label.clone(),
                        ws_disp,
                        entry.profile.clone(),
                        None,
                        rows,
                        cols,
                    ) {
                        Ok(new_term) => {
                            self.next_terminal_id += 1;
                            if *terminal_idx < self.terminals.len() {
                                self.terminals[*terminal_idx] = new_term;
                            } else {
                                self.terminals.push(new_term);
                                *terminal_idx = self.terminals.len().saturating_sub(1);
                            }
                            let ws_name = entry
                                .container_workspace_name
                                .as_deref()
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&entry.workspace_name);
                            let resolved_extra = resolve_extra_mounts(
                                &self.store,
                                &entry.workspace,
                                ws_name,
                                &entry.extra_mounts,
                            );
                            self.running_containers
                                .retain(|c| !container_id_matches(&c.id, &entry.container_id));
                            self.running_containers.push(RunningContainer {
                                id: new_cid.clone(),
                                name: entry.container_name.clone(),
                                image: Tool::from_id(&entry.tool_id)
                                    .map(|t| t.image_name().to_string())
                                    .unwrap_or_default(),
                                status: "Up 1 second".to_string(),
                                tool: Some(entry.tool_id.clone()),
                                profile: Some(entry.profile.clone()),
                                workspace: Some(entry.workspace.display().to_string()),
                                workspace_name: Some(entry.workspace_name.clone()),
                                session_id: entry.session_id.clone(),
                                ssh_enabled: Some(*target_enable),
                                extra_mounts: resolved_extra.clone(),
                            });
                            for sess in &mut self.all_sessions {
                                if let Some(lc) = &mut sess.live_container {
                                    if container_id_matches(&lc.id, &entry.container_id) {
                                        lc.id = new_cid.clone();
                                        lc.ssh_enabled = Some(*target_enable);
                                        lc.extra_mounts = resolved_extra.clone();
                                    }
                                }
                            }
                            self.active_terminal_idx =
                                (*terminal_idx).min(self.terminals.len().saturating_sub(1));
                            if self.tab != Tab::Terminal {
                                self.switch_tab(Tab::Terminal);
                            }
                            self.status_message = Some(format!(
                                "Restarted '{existing_label}' with SSH Agent {}.",
                                if *target_enable { "ON" } else { "OFF" }
                            ));
                            auto_close = true;
                        }
                        Err(err) => {
                            *error = Some(format!(
                                "Container restarted ({new_cid}), but attach failed: {err}"
                            ));
                        }
                    }
                }
                if !auto_close {
                    self.lifecycle_modal = Some(modal);
                }
            }
            LifecycleModal::RestartingMounts {
                terminal_idx,
                label,
                next_mounts,
                step,
                error,
                finished,
                receiver,
            } => {
                let mut auto_close = false;
                let mut attach_result: Option<(SuspendedSession, String)> = None;
                if let Some(rx) = receiver.as_ref() {
                    while let Ok(ev) = rx.try_recv() {
                        match ev {
                            RestartSshEvent::Step(msg) => {
                                *step = msg;
                            }
                            RestartSshEvent::Done { entry, result } => {
                                *finished = true;
                                refresh_needed = true;
                                match result {
                                    Ok(new_cid) => {
                                        attach_result = Some((*entry, new_cid));
                                    }
                                    Err(err) => {
                                        *error = Some(err);
                                    }
                                }
                            }
                        }
                    }
                }
                if *finished {
                    *receiver = None;
                }
                if let Some((entry, new_cid)) = attach_result {
                    let ws_name = entry
                        .container_workspace_name
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&entry.workspace_name);
                    let existing_mounts: Vec<ExtraMount> = next_mounts
                        .iter()
                        .filter(|m| resolve_path(&m.host_path).is_dir())
                        .cloned()
                        .collect();
                    let resolved_extra = resolve_extra_mounts(
                        &self.store,
                        &entry.workspace,
                        ws_name,
                        &existing_mounts,
                    );
                    let mount_count = resolved_extra.len();
                    let mount_summary = match mount_count {
                        0 => "primary workspace only".to_string(),
                        1 => "1 extra mount".to_string(),
                        n => format!("{n} extra mounts"),
                    };

                    let update_tracking =
                        |running_containers: &mut Vec<RunningContainer>,
                         all_sessions: &mut [AiSession]| {
                            running_containers
                                .retain(|c| !container_id_matches(&c.id, &entry.container_id));
                            running_containers.push(RunningContainer {
                                id: new_cid.clone(),
                                name: entry.container_name.clone(),
                                image: Tool::from_id(&entry.tool_id)
                                    .map(|t| t.image_name().to_string())
                                    .unwrap_or_default(),
                                status: "Up 1 second".to_string(),
                                tool: Some(entry.tool_id.clone()),
                                profile: Some(entry.profile.clone()),
                                workspace: Some(entry.workspace.display().to_string()),
                                workspace_name: Some(entry.workspace_name.clone()),
                                session_id: entry.session_id.clone(),
                                ssh_enabled: Some(entry.ssh_agent_enabled),
                                extra_mounts: resolved_extra.clone(),
                            });
                            for sess in all_sessions.iter_mut() {
                                if let Some(lc) = &mut sess.live_container {
                                    if container_id_matches(&lc.id, &entry.container_id) {
                                        lc.id = new_cid.clone();
                                        lc.extra_mounts = resolved_extra.clone();
                                    }
                                }
                            }
                        };

                    if let Some(tidx) = *terminal_idx {
                        let ws_disp = self.store.format_display_path(&entry.workspace);
                        let existing_label = self
                            .terminals
                            .get(tidx)
                            .map(|t| t.label.clone())
                            .unwrap_or_else(|| label.clone());
                        let (rows, cols) = self.terminal_viewport;
                        let id = self.next_terminal_id;
                        match crate::tui::terminal::EmbeddedTerminal::spawn_docker_attach(
                            id,
                            new_cid.clone(),
                            existing_label.clone(),
                            ws_disp,
                            entry.profile.clone(),
                            None,
                            rows,
                            cols,
                        ) {
                            Ok(new_term) => {
                                self.next_terminal_id += 1;
                                let final_idx = if tidx < self.terminals.len() {
                                    self.terminals[tidx] = new_term;
                                    tidx
                                } else {
                                    self.terminals.push(new_term);
                                    self.terminals.len().saturating_sub(1)
                                };
                                update_tracking(
                                    &mut self.running_containers,
                                    &mut self.all_sessions,
                                );
                                self.active_terminal_idx =
                                    final_idx.min(self.terminals.len().saturating_sub(1));
                                if self.tab != Tab::Terminal {
                                    self.switch_tab(Tab::Terminal);
                                }
                                self.status_message = Some(format!(
                                    "Restarted '{existing_label}' with {mount_summary}."
                                ));
                                auto_close = true;
                            }
                            Err(err) => {
                                *error = Some(format!(
                                    "Container restarted ({new_cid}), but attach failed: {err}"
                                ));
                            }
                        }
                    } else {
                        update_tracking(&mut self.running_containers, &mut self.all_sessions);
                        self.status_message =
                            Some(format!("Restarted '{label}' with {mount_summary}."));
                        auto_close = true;
                    }
                }
                if !auto_close {
                    self.lifecycle_modal = Some(modal);
                }
            }
        }

        refresh_needed
    }

    fn apply_max_recents_option(&mut self, next_limit: usize) {
        self.options.max_recents = next_limit;
        let _ = self.store.save_options(&self.options);
        self.store.max_recents = self.store.effective_max_recents(self.options.max_recents);
        self.recents = self.store.list_recents(&self.active_profile);
        self.clamp_selections();
    }

    fn handle_options_modal_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let mut modal = self.options_modal.take()?;
        let has_saved = self.saved_snapshot.is_some();
        let row_count = if has_saved { 10 } else { 8 };
        if modal.selected >= row_count {
            modal.selected = row_count - 1;
        }

        if let Some(action) = resolve_binding(OPTIONS_MODAL_BINDINGS, key) {
            match action {
                OptionsModalAction::Close => {
                    return None;
                }
                OptionsModalAction::MoveUp => {
                    modal.selected = if modal.selected == 0 {
                        row_count - 1
                    } else {
                        modal.selected - 1
                    };
                }
                OptionsModalAction::MoveDown => {
                    modal.selected = (modal.selected + 1) % row_count;
                }
                OptionsModalAction::OpenNotifications => {
                    self.options_modal = Some(modal);
                    self.notification_modal = Some(NotificationSettingsModal::new());
                    return None;
                }
                OptionsModalAction::SuspendNow => {
                    let entries = collect_suspended_sessions(
                        &self.store,
                        &self.running_containers,
                        &self.all_sessions,
                        &self.terminals,
                        self.active_terminal_idx,
                    );
                    if entries.is_empty() {
                        self.status_message = Some("No running AI containers to suspend.".into());
                    } else {
                        self.begin_suspend_and_quit(entries);
                        return None;
                    }
                }
                OptionsModalAction::RestoreSaved => {
                    if has_saved {
                        if let Some(snap) = self.saved_snapshot.clone() {
                            self.begin_restore_snapshot(snap);
                            return None;
                        }
                    }
                }
                OptionsModalAction::DiscardSaved => {
                    if has_saved {
                        let _ = self.store.clear_suspended_snapshot();
                        self.saved_snapshot = None;
                        self.status_message = Some("Discarded saved suspended snapshot.".into());
                        modal.selected = modal.selected.min(7);
                    }
                }
                OptionsModalAction::PrevValue => match modal.selected {
                    0 => {
                        self.options.quit_behavior = self.options.quit_behavior.prev();
                        let _ = self.store.save_options(&self.options);
                    }
                    1 => {
                        self.options.launch_session_mode =
                            self.options.launch_session_mode.toggle();
                        let _ = self.store.save_options(&self.options);
                    }
                    4 => {
                        let next = prev_recent_limit(self.options.max_recents);
                        self.apply_max_recents_option(next);
                    }
                    5 => {
                        self.options.terminal_refresh_mode =
                            self.options.terminal_refresh_mode.prev();
                        let _ = self.store.save_options(&self.options);
                    }
                    _ => {}
                },
                OptionsModalAction::NextValue => match modal.selected {
                    0 => {
                        self.options.quit_behavior = self.options.quit_behavior.next();
                        let _ = self.store.save_options(&self.options);
                    }
                    1 => {
                        self.options.launch_session_mode =
                            self.options.launch_session_mode.toggle();
                        let _ = self.store.save_options(&self.options);
                    }
                    4 => {
                        let next = next_recent_limit(self.options.max_recents);
                        self.apply_max_recents_option(next);
                    }
                    5 => {
                        self.options.terminal_refresh_mode =
                            self.options.terminal_refresh_mode.next();
                        let _ = self.store.save_options(&self.options);
                    }
                    _ => {}
                },
                OptionsModalAction::Activate => match modal.selected {
                    0 => {
                        self.options.quit_behavior = self.options.quit_behavior.next();
                        let _ = self.store.save_options(&self.options);
                    }
                    1 => {
                        self.options.launch_session_mode =
                            self.options.launch_session_mode.toggle();
                        let _ = self.store.save_options(&self.options);
                    }
                    2 => {
                        self.options.auto_restore_on_launch = !self.options.auto_restore_on_launch;
                        let _ = self.store.save_options(&self.options);
                    }
                    3 => {
                        self.options.reopen_terminals_on_restore =
                            !self.options.reopen_terminals_on_restore;
                        let _ = self.store.save_options(&self.options);
                    }
                    4 => {
                        let next = next_recent_limit(self.options.max_recents);
                        self.apply_max_recents_option(next);
                    }
                    5 => {
                        self.options.terminal_refresh_mode =
                            self.options.terminal_refresh_mode.next();
                        let _ = self.store.save_options(&self.options);
                    }
                    6 => {
                        self.options_modal = Some(modal);
                        self.notification_modal = Some(NotificationSettingsModal::new());
                        return None;
                    }
                    7 => {
                        let entries = collect_suspended_sessions(
                            &self.store,
                            &self.running_containers,
                            &self.all_sessions,
                            &self.terminals,
                            self.active_terminal_idx,
                        );
                        if entries.is_empty() {
                            self.status_message =
                                Some("No running AI containers to suspend.".into());
                        } else {
                            self.begin_suspend_and_quit(entries);
                            return None;
                        }
                    }
                    8 if has_saved => {
                        if let Some(snap) = self.saved_snapshot.clone() {
                            self.begin_restore_snapshot(snap);
                            return None;
                        }
                    }
                    9 if has_saved => {
                        let _ = self.store.clear_suspended_snapshot();
                        self.saved_snapshot = None;
                        self.status_message = Some("Discarded saved suspended snapshot.".into());
                        modal.selected = 7;
                    }
                    _ => {}
                },
            }
        }

        self.options_modal = Some(modal);
        None
    }

    pub fn send_test_notification(&mut self) {
        if !self.options.notifications.any_channel_enabled() {
            let msg = "Enable at least one notification channel above first.".to_string();
            if let Some(m) = &mut self.notification_modal {
                m.last_test_result = Some((false, msg.clone()));
            }
            self.status_message = Some(msg);
            return;
        }
        if let Some(m) = &mut self.notification_modal {
            m.last_test_result = Some((true, "Sending test notification...".to_string()));
        }
        let payload = build_test_payload(&self.options.notifications);
        self.pending_notifications.push(payload);
    }

    fn notification_text_field_value(&self, row: usize) -> String {
        let n = &self.options.notifications;
        match row {
            9 => n.ntfy_topic.clone(),
            10 => n.ntfy_title_prefix.clone(),
            11 => n.ntfy_server_url.clone(),
            12 => n.ntfy_token.clone(),
            _ => String::new(),
        }
    }

    fn apply_notification_text_field(&mut self, row: usize, value: String) {
        let trimmed = value.trim().to_string();
        match row {
            9 => self.options.notifications.ntfy_topic = trimmed,
            10 => self.options.notifications.ntfy_title_prefix = trimmed,
            11 => {
                self.options.notifications.ntfy_server_url = if trimmed.is_empty() {
                    crate::config::DEFAULT_NTFY_SERVER_URL.to_string()
                } else {
                    trimmed
                };
            }
            12 => self.options.notifications.ntfy_token = trimmed,
            _ => {}
        }
        let _ = self.store.save_options(&self.options);
    }

    fn handle_notification_modal_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        const ROW_COUNT: usize = 14;
        let mut modal = self.notification_modal.take()?;
        if modal.selected >= ROW_COUNT {
            modal.selected = ROW_COUNT - 1;
        }

        if let Some(mut edit) = modal.editing.take() {
            match key.code {
                KeyCode::Esc => {
                    // Cancel active text edit cleanly without closing modal
                }
                KeyCode::Enter => {
                    let row = edit.row;
                    let text = edit.text;
                    self.apply_notification_text_field(row, text);
                }
                KeyCode::Left => {
                    if let Some((prev_idx, _)) = edit.text[..edit.cursor].char_indices().next_back()
                    {
                        edit.cursor = prev_idx;
                    }
                    modal.editing = Some(edit);
                }
                KeyCode::Right => {
                    if let Some(ch) = edit.text[edit.cursor..].chars().next() {
                        edit.cursor += ch.len_utf8();
                    }
                    modal.editing = Some(edit);
                }
                KeyCode::Home => {
                    edit.cursor = 0;
                    modal.editing = Some(edit);
                }
                KeyCode::End => {
                    edit.cursor = edit.text.len();
                    modal.editing = Some(edit);
                }
                KeyCode::Backspace => {
                    if let Some((prev_idx, _)) = edit.text[..edit.cursor].char_indices().next_back()
                    {
                        edit.text.remove(prev_idx);
                        edit.cursor = prev_idx;
                    }
                    modal.editing = Some(edit);
                }
                KeyCode::Delete => {
                    if edit.cursor < edit.text.len() {
                        edit.text.remove(edit.cursor);
                    }
                    modal.editing = Some(edit);
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    edit.text.insert(edit.cursor, c);
                    edit.cursor += c.len_utf8();
                    modal.editing = Some(edit);
                }
                _ => {
                    modal.editing = Some(edit);
                }
            }
            self.notification_modal = Some(modal);
            return None;
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Char('n') => {
                return None;
            }
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                modal.selected = if modal.selected == 0 {
                    ROW_COUNT - 1
                } else {
                    modal.selected - 1
                };
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                modal.selected = (modal.selected + 1) % ROW_COUNT;
            }
            KeyCode::Char('t') | KeyCode::Char('T') => {
                self.notification_modal = Some(modal);
                self.send_test_notification();
                return None;
            }
            KeyCode::Left if modal.selected == 6 => {
                self.options.notifications.focus_policy =
                    self.options.notifications.focus_policy.prev();
                let _ = self.store.save_options(&self.options);
            }
            KeyCode::Right if modal.selected == 6 => {
                self.options.notifications.focus_policy =
                    self.options.notifications.focus_policy.next();
                let _ = self.store.save_options(&self.options);
            }
            KeyCode::Left if modal.selected == 8 => {
                self.options.notifications.cooldown_secs =
                    prev_notify_cooldown(self.options.notifications.cooldown_secs);
                let _ = self.store.save_options(&self.options);
            }
            KeyCode::Right if modal.selected == 8 => {
                self.options.notifications.cooldown_secs =
                    next_notify_cooldown(self.options.notifications.cooldown_secs);
                let _ = self.store.save_options(&self.options);
            }
            KeyCode::Char('e') | KeyCode::Char('E') if (9..=12).contains(&modal.selected) => {
                let cur = self.notification_text_field_value(modal.selected);
                let len = cur.len();
                modal.editing = Some(NotificationEditBuffer {
                    row: modal.selected,
                    text: cur,
                    cursor: len,
                });
            }
            KeyCode::Enter | KeyCode::Char(' ') => match modal.selected {
                0 => {
                    self.options.notifications.channel_os_desktop =
                        !self.options.notifications.channel_os_desktop;
                    let _ = self.store.save_options(&self.options);
                }
                1 => {
                    self.options.notifications.channel_terminal_osc =
                        !self.options.notifications.channel_terminal_osc;
                    let _ = self.store.save_options(&self.options);
                }
                2 => {
                    self.options.notifications.channel_terminal_bell =
                        !self.options.notifications.channel_terminal_bell;
                    let _ = self.store.save_options(&self.options);
                }
                3 => {
                    self.options.notifications.channel_ntfy =
                        !self.options.notifications.channel_ntfy;
                    let _ = self.store.save_options(&self.options);
                }
                4 => {
                    self.options.notifications.notify_on_permission =
                        !self.options.notifications.notify_on_permission;
                    let _ = self.store.save_options(&self.options);
                }
                5 => {
                    self.options.notifications.notify_on_ready =
                        !self.options.notifications.notify_on_ready;
                    let _ = self.store.save_options(&self.options);
                }
                6 => {
                    self.options.notifications.focus_policy =
                        self.options.notifications.focus_policy.next();
                    let _ = self.store.save_options(&self.options);
                }
                7 => {
                    self.options.notifications.sound_enabled =
                        !self.options.notifications.sound_enabled;
                    let _ = self.store.save_options(&self.options);
                }
                8 => {
                    self.options.notifications.cooldown_secs =
                        next_notify_cooldown(self.options.notifications.cooldown_secs);
                    let _ = self.store.save_options(&self.options);
                }
                9..=12 => {
                    let cur = self.notification_text_field_value(modal.selected);
                    let len = cur.len();
                    modal.editing = Some(NotificationEditBuffer {
                        row: modal.selected,
                        text: cur,
                        cursor: len,
                    });
                }
                13 => {
                    self.notification_modal = Some(modal);
                    self.send_test_notification();
                    return None;
                }
                _ => {}
            },
            _ => {}
        }

        self.notification_modal = Some(modal);
        None
    }

    fn handle_lifecycle_modal_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let mut modal = self.lifecycle_modal.take()?;
        match &mut modal {
            LifecycleModal::RestorePrompt { snapshot, selected } => {
                let total_choices = 3usize;
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        *selected = if *selected == 0 {
                            total_choices - 1
                        } else {
                            *selected - 1
                        };
                        self.lifecycle_modal = Some(modal);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        *selected = (*selected + 1) % total_choices;
                        self.lifecycle_modal = Some(modal);
                    }
                    KeyCode::Char('r') | KeyCode::Char('R') | KeyCode::Char('y') => {
                        let snap = snapshot.clone();
                        self.begin_restore_snapshot(snap);
                    }
                    KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => {
                        self.status_message = Some(format!(
                            "Skipped auto-restore — {} saved session(s) kept (press 'o' -> Restore anytime).",
                            snapshot.sessions.len()
                        ));
                    }
                    KeyCode::Char('x') | KeyCode::Char('X') => {
                        let _ = self.store.clear_suspended_snapshot();
                        self.saved_snapshot = None;
                        self.status_message = Some("Discarded saved suspended snapshot.".into());
                    }
                    KeyCode::Enter => match *selected {
                        0 => {
                            let snap = snapshot.clone();
                            self.begin_restore_snapshot(snap);
                        }
                        1 => {
                            self.status_message = Some(format!(
                                "Kept {} suspended session(s) on disk (press 'o' -> Restore).",
                                snapshot.sessions.len()
                            ));
                        }
                        _ => {
                            let _ = self.store.clear_suspended_snapshot();
                            self.saved_snapshot = None;
                            self.status_message =
                                Some("Discarded saved suspended snapshot.".into());
                        }
                    },
                    _ => {
                        self.lifecycle_modal = Some(modal);
                    }
                }
            }
            LifecycleModal::Suspending { finished, .. } => {
                if *finished {
                    match key.code {
                        KeyCode::Enter | KeyCode::Char('q') => {
                            self.terminals.clear();
                            self.should_quit = true;
                        }
                        KeyCode::Esc => {
                            self.status_message =
                                Some("Some containers failed to stop cleanly.".into());
                        }
                        _ => {
                            self.lifecycle_modal = Some(modal);
                        }
                    }
                } else {
                    self.lifecycle_modal = Some(modal);
                }
            }
            LifecycleModal::Restoring {
                finished,
                remaining,
                failed_entries,
                saved_at_epoch,
                ..
            } => {
                if *finished {
                    match key.code {
                        KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => {}
                        KeyCode::Char('r') | KeyCode::Char('R') => {
                            let mut retry_list = failed_entries.clone();
                            retry_list.extend(remaining.iter().cloned());
                            if !retry_list.is_empty() {
                                self.begin_restore_snapshot(SuspendedSnapshot {
                                    saved_at_epoch: *saved_at_epoch,
                                    sessions: retry_list,
                                });
                            }
                        }
                        KeyCode::Char('x') | KeyCode::Char('X') => {
                            let _ = self.store.clear_suspended_snapshot();
                            self.saved_snapshot = None;
                            self.status_message =
                                Some("Discarded remaining saved sessions.".into());
                        }
                        _ => {
                            self.lifecycle_modal = Some(modal);
                        }
                    }
                } else {
                    self.lifecycle_modal = Some(modal);
                }
            }
            LifecycleModal::RestartSshConfirm {
                terminal_idx,
                entry,
                target_enable,
            } => match key.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    if let Err(err) = self
                        .store
                        .set_project_ssh_agent(&entry.workspace, *target_enable)
                    {
                        self.status_message = Some(format!("Failed to update SSH setting: {err}"));
                        return None;
                    }
                    if resolve_path(&entry.workspace) == resolve_path(&self.active_workspace) {
                        self.ssh_enabled = *target_enable;
                    }
                    let mut next_entry = entry.clone();
                    next_entry.ssh_agent_enabled = *target_enable;
                    let label = format!("{}:{}", next_entry.tool_id, next_entry.workspace_name);
                    let (rows, cols) = self.terminal_viewport;
                    let rx = start_ssh_restart_job(self.store.clone(), next_entry, rows, cols);
                    self.lifecycle_modal = Some(LifecycleModal::RestartingSsh {
                        terminal_idx: *terminal_idx,
                        label,
                        target_enable: *target_enable,
                        step: "Stopping container...".into(),
                        error: None,
                        finished: false,
                        receiver: Some(rx),
                    });
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                    self.status_message = Some("Cancelled SSH container restart.".into());
                }
                _ => {
                    self.lifecycle_modal = Some(modal);
                }
            },
            LifecycleModal::RestartingSsh { finished, .. } => {
                if !*finished
                    || !matches!(key.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q'))
                {
                    self.lifecycle_modal = Some(modal);
                }
            }
            LifecycleModal::RestartMountsConfirm {
                terminal_idx,
                entry,
                original_mounts,
                next_mounts,
            } => match key.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    if let Err(err) =
                        self.persist_workspace_mounts_from_modal(&entry.workspace, next_mounts)
                    {
                        self.status_message = Some(err);
                        return None;
                    }
                    let mut next_entry = entry.clone();
                    next_entry.extra_mounts = next_mounts.clone();
                    let label = format!("{}:{}", next_entry.tool_id, next_entry.workspace_name);
                    let (rows, cols) = self.terminal_viewport;
                    let rx = start_mounts_restart_job(self.store.clone(), next_entry, rows, cols);
                    self.lifecycle_modal = Some(LifecycleModal::RestartingMounts {
                        terminal_idx: *terminal_idx,
                        label,
                        next_mounts: next_mounts.clone(),
                        step: "Stopping container...".into(),
                        error: None,
                        finished: false,
                        receiver: Some(rx),
                    });
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                    let primary_workspace = resolve_path(&entry.workspace);
                    let primary_workspace_name = entry
                        .container_workspace_name
                        .clone()
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| entry.workspace_name.clone());
                    let staged = next_mounts.clone();
                    let sel = 1usize.min(staged.len() + 1);
                    self.mounts_modal = Some(MountsModal {
                        primary_workspace,
                        primary_workspace_name,
                        target: MountsModalTarget::LiveContainer {
                            terminal_idx: *terminal_idx,
                            entry: Box::new(entry.clone()),
                            original_mounts: original_mounts.clone(),
                        },
                        mounts: staged,
                        selected: sel,
                        notice: None,
                        error: None,
                    });
                }
                _ => {
                    self.lifecycle_modal = Some(modal);
                }
            },
            LifecycleModal::RestartingMounts { finished, .. } => {
                if !*finished
                    || !matches!(key.code, KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q'))
                {
                    self.lifecycle_modal = Some(modal);
                }
            }
        }
        None
    }

    fn handle_build_log_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let mut close_finished = false;
        let mut reopen_picker: Option<bool> = None;

        if let Some(build) = &mut self.active_build {
            match key.code {
                KeyCode::Esc => {
                    if build.is_running() {
                        build.visible = false;
                        self.status_message = Some(format!(
                            "Building {} in background — press 'b' to view log.",
                            build.current_tool.image_name()
                        ));
                    } else {
                        close_finished = true;
                    }
                }
                KeyCode::Enter => {
                    if !build.is_running() {
                        close_finished = true;
                    }
                }
                KeyCode::Char('r') => {
                    if !build.is_running() {
                        reopen_picker = Some(build.no_cache);
                        close_finished = true;
                    }
                }
                KeyCode::Char('x') => {
                    if let Some(runner) = &build.runner {
                        if !runner.is_cancelling() {
                            runner.cancel();
                            build.push_line("Cancelling docker build...".to_string());
                            self.status_message = Some("Cancelling docker build...".into());
                        }
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    build.scroll_from_bottom = build
                        .scroll_from_bottom
                        .saturating_add(1)
                        .min(build.lines.len());
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    build.scroll_from_bottom = build.scroll_from_bottom.saturating_sub(1);
                }
                KeyCode::PageUp => {
                    build.scroll_from_bottom = build
                        .scroll_from_bottom
                        .saturating_add(10)
                        .min(build.lines.len());
                }
                KeyCode::PageDown => {
                    build.scroll_from_bottom = build.scroll_from_bottom.saturating_sub(10);
                }
                KeyCode::Home => {
                    build.scroll_from_bottom = build.lines.len();
                }
                KeyCode::End | KeyCode::Char('G') => {
                    build.scroll_from_bottom = 0;
                }
                _ => {}
            }
        }

        if close_finished {
            self.active_build = None;
            if let Some(no_cache) = reopen_picker {
                self.open_build_modal(no_cache, 0);
            }
        }
        None
    }

    fn open_profile_picker_modal(&mut self) {
        let selected = self
            .profiles
            .iter()
            .position(|p| p == &self.active_profile)
            .unwrap_or(0);
        self.profile_picker_modal = Some(ProfilePickerModal { selected });
    }

    fn handle_profile_picker_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let mut modal = self.profile_picker_modal.take()?;
        let total = self.profiles.len() + 1; // last row is "+ Create new profile..."
        match key.code {
            KeyCode::Esc => {
                return None;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                modal.selected = if modal.selected == 0 {
                    total - 1
                } else {
                    modal.selected - 1
                };
            }
            KeyCode::Down | KeyCode::Char('j') => {
                modal.selected = (modal.selected + 1) % total;
            }
            KeyCode::Char('n') => {
                self.creating_profile_input = Some(String::new());
                return None;
            }
            KeyCode::Char('H') => {
                if let Some(prof) = self.profiles.get(modal.selected).cloned() {
                    self.toggle_hooks_for_profile(&prof);
                    self.profile_picker_modal = Some(modal);
                    return Some(UiEffect::TriggerRefresh {
                        include_images: false,
                    });
                }
            }
            KeyCode::Enter => {
                if modal.selected >= self.profiles.len() {
                    self.creating_profile_input = Some(String::new());
                    return None;
                }
                if let Some(prof) = self.profiles.get(modal.selected).cloned() {
                    match self
                        .store
                        .set_active_profile(&prof, Some(&self.active_workspace))
                    {
                        Ok(()) => {
                            self.active_profile = prof.clone();
                            self.status_message =
                                Some(format!("Switched active profile to '{prof}'."));
                            self.refresh_local_config();
                        }
                        Err(e) => {
                            self.status_message = Some(format!("Error: {e}"));
                        }
                    }
                }
                return None;
            }
            _ => {}
        }
        self.profile_picker_modal = Some(modal);
        None
    }

    pub fn expand_user_path(&self, raw: &str) -> Option<PathBuf> {
        let mut trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
        {
            trimmed = &trimmed[1..trimmed.len() - 1];
            if trimmed.is_empty() {
                return None;
            }
        }
        let candidate = if trimmed == "~" {
            self.store.home_dir.clone()
        } else if let Some(rest) = trimmed
            .strip_prefix("~/")
            .or_else(|| trimmed.strip_prefix("~\\"))
        {
            self.store.home_dir.join(rest)
        } else {
            let p = PathBuf::from(trimmed);
            if p.is_relative() {
                self.active_workspace.join(p)
            } else {
                p
            }
        };
        Some(if candidate.is_dir() {
            resolve_path(&candidate)
        } else {
            candidate
        })
    }

    fn finish_dir_prompt(
        &mut self,
        target: PathBuf,
        purpose: DirPromptPurpose,
        created: bool,
    ) -> Option<UiEffect> {
        match purpose {
            DirPromptPurpose::SelectWorkspace => {
                let resolved = resolve_path(&target);
                self.active_workspace = resolved.clone();
                if let Some(mapped) = self.store.get_project_profile(&resolved) {
                    self.active_profile = mapped;
                }
                let disp = self.store.format_display_path(&resolved);
                let verb = if created {
                    "Created and selected workspace"
                } else {
                    "Selected workspace"
                };
                self.status_message =
                    Some(format!("{verb}: {disp} (profile: {})", self.active_profile));
                self.refresh_local_config();
                None
            }
            DirPromptPurpose::AddExtraMount => {
                let resolved = resolve_path(&target);
                if let Some(mut modal) = self.mounts_modal.take() {
                    if resolved == resolve_path(&modal.primary_workspace) {
                        modal.error = Some("Primary workspace is already mounted (locked).".into());
                    } else if modal
                        .mounts
                        .iter()
                        .any(|m| resolve_path(&m.host_path) == resolved)
                    {
                        modal.error = Some(format!(
                            "Directory is already mounted: {}",
                            self.store.format_display_path(&resolved)
                        ));
                    } else {
                        modal.mounts.push(ExtraMount {
                            host_path: resolved.clone(),
                            read_only: false,
                        });
                        modal.selected = modal.mounts.len();
                        modal.error = None;
                        if !modal.is_live() {
                            if let Err(err) = self.persist_workspace_mounts_from_modal(
                                &modal.primary_workspace,
                                &modal.mounts,
                            ) {
                                modal.error = Some(err);
                            } else {
                                let verb = if created {
                                    "Created & added extra mount"
                                } else {
                                    "Added extra mount"
                                };
                                self.status_message = Some(format!(
                                    "{verb}: {}",
                                    self.store.format_display_path(&resolved)
                                ));
                            }
                        }
                    }
                    modal.clamp_selection();
                    self.mounts_modal = Some(modal);
                }
                None
            }
            DirPromptPurpose::SelectRepoDir { no_cache, selected } => {
                let resolved = resolve_path(&target);
                let _ = self.store.set_saved_repo_dir(&resolved);
                self.status_message = Some(format!(
                    "Saved Docker build repository: {}",
                    self.store.format_display_path(&resolved)
                ));
                self.build_modal = Some(BuildModal {
                    selected: selected.min(BUILDABLE_TOOLS.len()),
                    no_cache,
                    repo_dir: Some(resolved),
                    error: None,
                });
                None
            }
            DirPromptPurpose::ResumeSession {
                tool,
                session_id,
                profile,
                container_workspace_name,
                ..
            } => {
                let resolved = resolve_path(&target);
                let ssh_enabled = self.store.should_mount_ssh_agent(&resolved);
                let extra_mounts = self.store.get_project_extra_mounts(&resolved);
                Some(UiEffect::Launch(LaunchOptions {
                    tool,
                    workspace: resolved,
                    profile,
                    resume_session_id: Some(session_id),
                    start_mode: SessionStartMode::New,
                    ssh_agent_enabled: ssh_enabled,
                    container_workspace_name,
                    extra_mounts,
                }))
            }
        }
    }

    fn handle_dir_prompt_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let mut modal = self.dir_prompt_modal.take()?;

        let selected_hint = match &modal.purpose {
            DirPromptPurpose::SelectWorkspace => {
                "Directory selected — press Enter to open workspace."
            }
            DirPromptPurpose::AddExtraMount => {
                "Directory selected — press Enter to add as extra mount."
            }
            DirPromptPurpose::SelectRepoDir { .. } => {
                "Directory selected — press Enter to use as build repository."
            }
            DirPromptPurpose::ResumeSession { .. } => "Directory selected — press Enter to resume.",
        };
        let created_hint = match &modal.purpose {
            DirPromptPurpose::SelectWorkspace => "Folder created — press Enter to open workspace.",
            DirPromptPurpose::AddExtraMount => {
                "Folder created — press Enter to add as extra mount."
            }
            DirPromptPurpose::SelectRepoDir { .. } => {
                "Folder created — press Enter to use as build repository."
            }
            DirPromptPurpose::ResumeSession { .. } => "Folder created — press Enter to resume.",
        };

        // If Directory Browser mode is open inside the modal, route keys via `DIR_PICKER_*_BINDINGS`
        if let Some(mut picker) = modal.dir_picker.take() {
            if picker.new_dir.is_some() {
                if let Some(action) = resolve_binding(DIR_PICKER_NEW_DIR_BINDINGS, key) {
                    match action {
                        DirPickerNewDirAction::Cancel => {
                            picker.cancel_new_dir();
                            modal.dir_picker = Some(picker);
                        }
                        DirPickerNewDirAction::Submit => {
                            if let Some(created) = picker.confirm_new_dir() {
                                modal.input = self.store.format_display_path(&created);
                                modal.suggestion_idx = None;
                                modal.confirm_create_path = None;
                                modal.error = None;
                                modal.hint = Some(created_hint.to_string());
                            } else {
                                modal.dir_picker = Some(picker);
                            }
                        }
                        DirPickerNewDirAction::Backspace => {
                            picker.pop_new_dir_char();
                            modal.dir_picker = Some(picker);
                        }
                        DirPickerNewDirAction::ClearInput => {
                            picker.clear_new_dir_input();
                            modal.dir_picker = Some(picker);
                        }
                    }
                } else if let KeyCode::Char(c) = key.code {
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT)
                    {
                        picker.push_new_dir_char(c);
                    }
                    modal.dir_picker = Some(picker);
                } else {
                    modal.dir_picker = Some(picker);
                }
                self.dir_prompt_modal = Some(modal);
                return None;
            }

            if let Some(action) = resolve_binding(DIR_PICKER_BINDINGS, key) {
                match action {
                    DirPickerAction::Close => {
                        modal.hint = None;
                    }
                    DirPickerAction::MoveUp => {
                        picker.move_up();
                        modal.dir_picker = Some(picker);
                    }
                    DirPickerAction::MoveDown => {
                        picker.move_down();
                        modal.dir_picker = Some(picker);
                    }
                    DirPickerAction::GoParent => {
                        picker.go_parent();
                        modal.dir_picker = Some(picker);
                    }
                    DirPickerAction::OpenSubdir => {
                        let entries = picker.visible_entries();
                        if matches!(
                            entries.get(picker.selected),
                            Some(dir_picker::DirPickerEntry::Subdir { .. })
                        ) {
                            picker.activate_selected();
                        }
                        modal.dir_picker = Some(picker);
                    }
                    DirPickerAction::Activate => {
                        if let Some(chosen) = picker.activate_selected() {
                            modal.input = self.store.format_display_path(&chosen);
                            modal.suggestion_idx = None;
                            modal.confirm_create_path = None;
                            modal.error = None;
                            modal.hint = Some(selected_hint.to_string());
                        } else {
                            modal.dir_picker = Some(picker);
                        }
                    }
                    DirPickerAction::PickHighlighted => {
                        let chosen = picker.pick_highlighted();
                        modal.input = self.store.format_display_path(&chosen);
                        modal.suggestion_idx = None;
                        modal.confirm_create_path = None;
                        modal.error = None;
                        modal.hint = Some(selected_hint.to_string());
                    }
                    DirPickerAction::NewFolder => {
                        picker.start_new_dir();
                        modal.dir_picker = Some(picker);
                    }
                    DirPickerAction::Backspace => {
                        if !picker.pop_filter_char() {
                            picker.go_parent();
                        }
                        modal.dir_picker = Some(picker);
                    }
                    DirPickerAction::ClearFilter => {
                        picker.clear_filter();
                        modal.dir_picker = Some(picker);
                    }
                    DirPickerAction::ToggleHidden => {
                        picker.toggle_hidden();
                        modal.dir_picker = Some(picker);
                    }
                }
            } else if let KeyCode::Char(c) = key.code {
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT)
                {
                    picker.push_filter_char(c);
                }
                modal.dir_picker = Some(picker);
            } else {
                modal.dir_picker = Some(picker);
            }
            self.dir_prompt_modal = Some(modal);
            return None;
        }

        if let Some(action) = resolve_binding(DIR_PROMPT_BINDINGS, key) {
            match action {
                DirPromptAction::Close => {
                    match modal.purpose {
                        DirPromptPurpose::SelectWorkspace => {
                            self.status_message = Some("Canceled folder selection.".into());
                        }
                        DirPromptPurpose::AddExtraMount => {}
                        DirPromptPurpose::SelectRepoDir { no_cache, selected } => {
                            self.open_build_modal(no_cache, selected);
                        }
                        DirPromptPurpose::ResumeSession { .. } => {
                            self.status_message = Some("Canceled resume.".into());
                        }
                    }
                    return None;
                }
                DirPromptAction::Autocomplete => {
                    if let Some(comp) = autocomplete_directory_input(
                        &self.store,
                        &self.active_workspace,
                        &modal.input,
                    ) {
                        modal.input = comp.completed_input;
                        modal.hint = comp.hint;
                        modal.suggestion_idx = None;
                        modal.confirm_create_path = None;
                        modal.error = None;
                    }
                }
                DirPromptAction::OpenBrowser => {
                    let start = self.expand_user_path(&modal.input);
                    modal.dir_picker = Some(
                        DirPicker::open(start.as_deref(), &self.active_workspace)
                            .with_allow_create(modal.purpose.allows_create()),
                    );
                    modal.hint = None;
                    modal.error = None;
                }
                DirPromptAction::PrevSuggestion => {
                    if !modal.suggestions.is_empty() {
                        let next = match modal.suggestion_idx {
                            Some(0) | None => modal.suggestions.len() - 1,
                            Some(i) => i - 1,
                        };
                        modal.suggestion_idx = Some(next);
                        modal.input = self.store.format_display_path(&modal.suggestions[next]);
                        modal.confirm_create_path = None;
                        modal.hint = None;
                        modal.error = None;
                    }
                }
                DirPromptAction::NextSuggestion => {
                    if !modal.suggestions.is_empty() {
                        let next = match modal.suggestion_idx {
                            None => 0,
                            Some(i) => (i + 1) % modal.suggestions.len(),
                        };
                        modal.suggestion_idx = Some(next);
                        modal.input = self.store.format_display_path(&modal.suggestions[next]);
                        modal.confirm_create_path = None;
                        modal.hint = None;
                        modal.error = None;
                    }
                }
                DirPromptAction::Backspace => {
                    modal.input.pop();
                    modal.suggestion_idx = None;
                    modal.confirm_create_path = None;
                    modal.hint = None;
                    modal.error = None;
                }
                DirPromptAction::ClearInput => {
                    modal.input.clear();
                    modal.suggestion_idx = None;
                    modal.confirm_create_path = None;
                    modal.hint = None;
                    modal.error = None;
                }
                DirPromptAction::Submit => {
                    let Some(target) = self.expand_user_path(&modal.input) else {
                        modal.error = Some("Directory path cannot be empty.".into());
                        self.dir_prompt_modal = Some(modal);
                        return None;
                    };

                    if target.is_dir() {
                        if matches!(modal.purpose, DirPromptPurpose::SelectRepoDir { .. })
                            && !is_valid_repo_dir(&target)
                        {
                            modal.error = Some(
                                "Directory does not contain Dockerfile.claude (select the ai-cli-in-docker repo)."
                                    .into(),
                            );
                            self.dir_prompt_modal = Some(modal);
                            return None;
                        }
                        return self.finish_dir_prompt(target, modal.purpose, false);
                    }

                    if target.exists() {
                        modal.error = Some("Path exists and is not a directory.".into());
                        modal.confirm_create_path = None;
                        self.dir_prompt_modal = Some(modal);
                        return None;
                    }

                    if !modal.purpose.allows_create() {
                        modal.error = Some("Repository directory does not exist.".into());
                        self.dir_prompt_modal = Some(modal);
                        return None;
                    }

                    if modal.confirm_create_path.as_ref() == Some(&target) {
                        match std::fs::create_dir_all(&target) {
                            Ok(()) => {
                                return self.finish_dir_prompt(target, modal.purpose, true);
                            }
                            Err(e) => {
                                modal.error = Some(format!("Failed to create directory: {e}"));
                                modal.confirm_create_path = None;
                                self.dir_prompt_modal = Some(modal);
                                return None;
                            }
                        }
                    } else {
                        modal.confirm_create_path = Some(target);
                        modal.hint = None;
                        modal.error = None;
                        self.dir_prompt_modal = Some(modal);
                        return None;
                    }
                }
            }
        } else if let KeyCode::Char(c) = key.code {
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT)
            {
                modal.input.push(c);
                modal.suggestion_idx = None;
                modal.confirm_create_path = None;
                modal.hint = None;
                modal.error = None;
            }
        }

        self.dir_prompt_modal = Some(modal);
        None
    }

    fn handle_workspaces_key(&mut self, key: KeyEvent) -> Option<UiEffect> {
        let action = resolve_binding(WORKSPACES_BINDINGS, key)?;
        match action {
            WorkspacesKeyAction::CycleGrouping => {
                let prev_project = {
                    let rows = self.recent_rows();
                    match rows.get(self.recents_selected) {
                        Some(RecentRow::Project(p)) => Some(p.path.clone()),
                        _ => None,
                    }
                };
                self.recent_group_by = self.recent_group_by.next();
                self.recents_selected = 0;
                if let Some(path) = prev_project {
                    let rows = self.recent_rows();
                    if let Some(idx) = rows
                        .iter()
                        .position(|r| matches!(r, RecentRow::Project(p) if p.path == path))
                    {
                        self.recents_selected = idx;
                    }
                }
                self.clamp_selections();
                self.status_message = Some(format!(
                    "Recent projects grouping: {}",
                    self.recent_group_by.label()
                ));
            }
            WorkspacesKeyAction::StartSearch => {
                self.workspace_pane = WorkspacePane::Recents;
                self.recent_search_active = true;
                self.status_message = Some(
                    "Search projects: type to filter, ↑/↓ navigate, Enter lock, Esc clear.".into(),
                );
            }
            WorkspacesKeyAction::ViewProjectSessions => {
                let selected_proj = {
                    let rows = self.recent_rows();
                    match rows.get(self.recents_selected) {
                        Some(RecentRow::Project(p)) => Some((*p).clone()),
                        _ => None,
                    }
                };
                if let Some(proj) = selected_proj {
                    let resolved = resolve_path(&proj.path);
                    let scope = ProjectScope {
                        workspace_name: self.store.unique_workspace_name(&resolved),
                        display_name: self.store.format_display_path(&resolved),
                        path: Some(resolved),
                    };
                    self.scope_sessions_to_project(scope, true);
                    self.switch_tab(Tab::Sessions);
                } else {
                    self.status_message = Some(
                        "Highlight a recent project on the left, then press 's' to view its sessions."
                            .into(),
                    );
                }
            }
            WorkspacesKeyAction::FoldAll => {
                if self.workspace_pane != WorkspacePane::Recents {
                    return None;
                }
                if self.recent_group_by == RecentGroupBy::Flat {
                    self.status_message =
                        Some("Currently in Flat view — press 'g' to group recent projects.".into());
                    return None;
                }
                let filtered = self.filtered_recents();
                let all_keys = all_recent_group_keys(&filtered, &self.store, self.recent_group_by);
                if all_keys.is_empty() {
                    return None;
                }
                let current_group_key = {
                    let rows = self.recent_rows();
                    match rows.get(self.recents_selected) {
                        Some(RecentRow::GroupHeader { key, .. }) => Some(key.clone()),
                        Some(RecentRow::Project(_)) => {
                            parent_recent_header_index(&rows, self.recents_selected).and_then(
                                |h_idx| match rows.get(h_idx) {
                                    Some(RecentRow::GroupHeader { key, .. }) => Some(key.clone()),
                                    _ => None,
                                },
                            )
                        }
                        None => None,
                    }
                };
                let all_collapsed = {
                    let set = self
                        .collapsed_recent_groups
                        .entry(self.recent_group_by)
                        .or_default();
                    all_keys.iter().all(|k| set.contains(k))
                };
                if all_collapsed {
                    self.collapsed_recent_groups
                        .entry(self.recent_group_by)
                        .or_default()
                        .clear();
                    self.status_message = Some("Expanded all recent project groups.".into());
                } else {
                    let set = self
                        .collapsed_recent_groups
                        .entry(self.recent_group_by)
                        .or_default();
                    for k in all_keys {
                        set.insert(k);
                    }
                    self.status_message = Some("Collapsed all recent project groups.".into());
                }
                if let Some(gk) = current_group_key {
                    let rows = self.recent_rows();
                    if let Some(idx) = rows
                        .iter()
                        .position(|r| matches!(r, RecentRow::GroupHeader { key, .. } if key == &gk))
                    {
                        self.recents_selected = idx;
                    }
                }
                self.clamp_selections();
            }
            WorkspacesKeyAction::LeftOrCollapse => match self.workspace_pane {
                WorkspacePane::Profiles => {
                    self.workspace_pane = WorkspacePane::Recents;
                }
                WorkspacePane::Recents => {
                    let action = {
                        let rows = self.recent_rows();
                        match rows.get(self.recents_selected) {
                            Some(RecentRow::GroupHeader { key, collapsed, .. }) => {
                                if !collapsed {
                                    Some(Ok(key.clone()))
                                } else {
                                    None
                                }
                            }
                            Some(RecentRow::Project(_)) => {
                                parent_recent_header_index(&rows, self.recents_selected).map(Err)
                            }
                            None => None,
                        }
                    };
                    match action {
                        Some(Ok(key)) => {
                            self.toggle_recent_group_collapse(&key, Some(true));
                            self.clamp_selections();
                        }
                        Some(Err(parent_idx)) => {
                            self.recents_selected = parent_idx;
                        }
                        None => {}
                    }
                }
            },
            WorkspacesKeyAction::FocusRecents => {
                self.workspace_pane = WorkspacePane::Recents;
            }
            WorkspacesKeyAction::RightOrExpand => match self.workspace_pane {
                WorkspacePane::Profiles => {}
                WorkspacePane::Recents => {
                    let collapsed_key = {
                        let rows = self.recent_rows();
                        match rows.get(self.recents_selected) {
                            Some(RecentRow::GroupHeader { key, collapsed, .. }) if *collapsed => {
                                Some(key.clone())
                            }
                            _ => None,
                        }
                    };
                    if let Some(key) = collapsed_key {
                        self.toggle_recent_group_collapse(&key, Some(false));
                        self.clamp_selections();
                    } else {
                        self.workspace_pane = WorkspacePane::Profiles;
                    }
                }
            },
            WorkspacesKeyAction::FocusProfiles => {
                self.workspace_pane = WorkspacePane::Profiles;
            }
            WorkspacesKeyAction::SpaceToggleOrSwitch => match self.workspace_pane {
                WorkspacePane::Profiles => {
                    self.workspace_pane = WorkspacePane::Recents;
                }
                WorkspacePane::Recents => {
                    let header_key = {
                        let rows = self.recent_rows();
                        match rows.get(self.recents_selected) {
                            Some(RecentRow::GroupHeader { key, .. }) => Some(key.clone()),
                            _ => None,
                        }
                    };
                    if let Some(key) = header_key {
                        self.toggle_recent_group_collapse(&key, None);
                        self.clamp_selections();
                    } else {
                        self.workspace_pane = WorkspacePane::Profiles;
                    }
                }
            },
            WorkspacesKeyAction::MoveUp => match self.workspace_pane {
                WorkspacePane::Recents => {
                    let len = self.recent_rows().len();
                    if len > 0 {
                        self.recents_selected = if self.recents_selected == 0 {
                            len - 1
                        } else {
                            self.recents_selected - 1
                        };
                    }
                }
                WorkspacePane::Profiles => {
                    if !self.profiles.is_empty() {
                        self.profiles_selected = if self.profiles_selected == 0 {
                            self.profiles.len() - 1
                        } else {
                            self.profiles_selected - 1
                        };
                    }
                }
            },
            WorkspacesKeyAction::MoveDown => match self.workspace_pane {
                WorkspacePane::Recents => {
                    let len = self.recent_rows().len();
                    if len > 0 {
                        self.recents_selected = (self.recents_selected + 1) % len;
                    }
                }
                WorkspacePane::Profiles => {
                    if !self.profiles.is_empty() {
                        self.profiles_selected = (self.profiles_selected + 1) % self.profiles.len();
                    }
                }
            },
            WorkspacesKeyAction::ManageMounts => {
                let target_ws = if self.workspace_pane == WorkspacePane::Recents {
                    let rows = self.recent_rows();
                    match rows.get(self.recents_selected) {
                        Some(RecentRow::Project(p)) => Some(p.path.clone()),
                        _ => None,
                    }
                } else {
                    Some(self.active_workspace.clone())
                };
                if let Some(ws) = target_ws {
                    self.open_mounts_modal_for_workspace(ws);
                } else {
                    self.status_message = Some(
                        "Highlight a project row, then press 'm' to manage mounted directories."
                            .into(),
                    );
                }
            }
            WorkspacesKeyAction::NewProfile => {
                self.creating_profile_input = Some(String::new());
            }
            WorkspacesKeyAction::ToggleHooks => {
                let target_profile = match self.workspace_pane {
                    WorkspacePane::Profiles => self
                        .profiles
                        .get(self.profiles_selected)
                        .cloned()
                        .unwrap_or_else(|| self.active_profile.clone()),
                    WorkspacePane::Recents => {
                        let rows = self.recent_rows();
                        match rows.get(self.recents_selected) {
                            Some(RecentRow::Project(r)) => r.profile.clone(),
                            Some(RecentRow::GroupHeader { key, .. })
                                if self.recent_group_by == RecentGroupBy::Profile =>
                            {
                                key.clone()
                            }
                            _ => self.active_profile.clone(),
                        }
                    }
                };
                self.toggle_hooks_for_profile(&target_profile);
                return Some(UiEffect::TriggerRefresh {
                    include_images: false,
                });
            }
            WorkspacesKeyAction::Activate => match self.workspace_pane {
                WorkspacePane::Recents => {
                    enum RecentAction {
                        ToggleGroup(String),
                        Activate(RecentProject),
                    }
                    let action = {
                        let rows = self.recent_rows();
                        match rows.get(self.recents_selected) {
                            Some(RecentRow::GroupHeader { key, .. }) => {
                                Some(RecentAction::ToggleGroup(key.clone()))
                            }
                            Some(RecentRow::Project(p)) => {
                                Some(RecentAction::Activate((*p).clone()))
                            }
                            None => None,
                        }
                    };
                    match action {
                        Some(RecentAction::ToggleGroup(key)) => {
                            self.toggle_recent_group_collapse(&key, None);
                            self.clamp_selections();
                        }
                        Some(RecentAction::Activate(proj)) => {
                            self.active_workspace = proj.path.clone();
                            self.active_profile = proj.profile.clone();
                            let _ = self
                                .store
                                .set_active_profile(&proj.profile, Some(&proj.path));
                            self.status_message = Some(format!(
                                "Active workspace: {} (profile: {})",
                                self.store.format_display_path(&proj.path),
                                proj.profile
                            ));
                            self.refresh_local_config();
                        }
                        None => {}
                    }
                }
                WorkspacePane::Profiles => {
                    if let Some(prof) = self.profiles.get(self.profiles_selected).cloned() {
                        match self
                            .store
                            .set_active_profile(&prof, Some(&self.active_workspace))
                        {
                            Ok(()) => {
                                self.active_profile = prof.clone();
                                self.status_message =
                                    Some(format!("Switched active profile to '{prof}'."));
                                self.refresh_local_config();
                            }
                            Err(e) => {
                                self.status_message = Some(format!("Error: {e}"));
                            }
                        }
                    }
                }
            },
        }
        None
    }
}

pub fn run_tui(store: ProfileStore, workspace: PathBuf, initial_tab: Tab) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new(store.clone(), workspace, initial_tab);
    if let Ok(size) = terminal.size() {
        app.resize_active_terminal(size.width, size.height);
    }
    app.check_startup_restore();
    let worker = RefreshWorker::spawn(store);
    let dispatcher = NotificationDispatcher::spawn();
    let clipboard = ClipboardBridge::spawn();
    let result = run_loop(&mut terminal, &mut app, &worker, &dispatcher, &clipboard);
    clipboard.shutdown();
    dispatcher.shutdown();
    worker.shutdown();

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        LeaveAlternateScreen,
        DisableMouseCapture,
        DisableBracketedPaste
    )?;
    terminal.show_cursor()?;

    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    worker: &RefreshWorker,
    dispatcher: &NotificationDispatcher,
    clipboard: &ClipboardBridge,
) -> Result<()> {
    let mut last_mouse_capture = app.mouse_capture_enabled;
    let mut last_worker_ctx: Option<(bool, TerminalRefreshMode)> = None;
    let mut needs_redraw = true;

    while !app.should_quit {
        let on_terminal_tab = app.tab == Tab::Terminal;
        let current_ctx = (on_terminal_tab, app.options.terminal_refresh_mode);
        if last_worker_ctx != Some(current_ctx) {
            let was_on_terminal = last_worker_ctx.is_some_and(|(was_term, _)| was_term);
            worker.set_tab_context(on_terminal_tab, app.options.terminal_refresh_mode);
            if was_on_terminal && !on_terminal_tab {
                worker.trigger_refresh(false);
            }
            last_worker_ctx = Some(current_ctx);
            needs_redraw = true;
        }

        if app.mouse_capture_enabled != last_mouse_capture {
            if app.mouse_capture_enabled {
                execute!(terminal.backend_mut(), EnableMouseCapture)?;
            } else {
                execute!(terminal.backend_mut(), DisableMouseCapture)?;
            }
            last_mouse_capture = app.mouse_capture_enabled;
            needs_redraw = true;
        }
        // Drain any completed background worker events without blocking
        while let Some(ev) = worker.try_recv() {
            match ev {
                WorkerEvent::Busy(busy) => {
                    if app.is_refreshing != busy {
                        app.is_refreshing = busy;
                        if app.tab != Tab::Terminal || app.has_modal_open() {
                            needs_redraw = true;
                        }
                    }
                }
                WorkerEvent::Snapshot {
                    running_containers,
                    all_sessions,
                    image_statuses,
                } => {
                    app.apply_snapshot(running_containers, all_sessions, image_statuses);
                    needs_redraw = true;
                }
                WorkerEvent::HookStates { hooks } => {
                    if app.apply_hook_states(hooks) {
                        needs_redraw = true;
                    }
                }
                WorkerEvent::ActionResult { message } => {
                    app.status_message = Some(message);
                    needs_redraw = true;
                }
            }
        }

        if app.active_build.is_some()
            || app.lifecycle_modal.is_some()
            || app.active_paste_bridge.is_some()
        {
            needs_redraw = true;
        }

        // Drain any streaming docker build log lines & refresh images on completion
        if app.drain_build_events() {
            worker.trigger_refresh(true);
            needs_redraw = true;
        }

        if app.drain_lifecycle_events() {
            worker.trigger_refresh(false);
            needs_redraw = true;
        }

        app.drain_paste_bridge_events();

        if app.drain_terminal_clipboard_events() {
            for text in std::mem::take(&mut app.pending_clipboard_copies) {
                clipboard.copy(text);
            }
        }

        while let Some(fb) = clipboard.try_recv() {
            if let Some(osc) = &fb.osc52_passthrough {
                use std::io::Write;
                let mut stdout = io::stdout();
                let _ = stdout.write_all(osc.as_bytes());
                let _ = stdout.flush();
            }
            app.apply_clipboard_feedback(fb);
            needs_redraw = true;
        }

        if app.expire_copy_flash() {
            needs_redraw = true;
        }

        if app.poll_terminals() {
            worker.trigger_refresh(false);
            needs_redraw = true;
        }

        // Dispatch any newly triggered local OS / terminal OSC / Bell / ntfy.sh alerts
        if !app.pending_notifications.is_empty() {
            let drained: Vec<NotificationPayload> = std::mem::take(&mut app.pending_notifications);
            for payload in drained {
                if let Some(term_notify) =
                    build_pending_terminal_notify(&app.options.notifications, &payload)
                {
                    use std::io::Write;
                    let mut stdout = io::stdout();
                    if let Some(osc) = &term_notify.osc_seq {
                        let _ = stdout.write_all(osc.as_bytes());
                    }
                    if term_notify.bell {
                        let _ = stdout.write_all(b"\x07");
                    }
                    let _ = stdout.flush();
                }
                dispatcher.dispatch_background(payload, app.options.notifications.clone());
            }
        }

        while let Some(fb) = dispatcher.try_recv() {
            if fb.is_test {
                if let Some(m) = &mut app.notification_modal {
                    m.last_test_result = Some((!fb.had_error, fb.summary.clone()));
                }
                app.status_message = Some(format!("Test notification: {}", fb.summary));
            } else if fb.had_error {
                if let Some(m) = &mut app.notification_modal {
                    m.last_test_result = Some((false, fb.summary.clone()));
                }
                app.status_message = Some(format!("Notify error: {}", fb.summary));
            }
            needs_redraw = true;
        }

        if let Ok(size) = terminal.size() {
            app.resize_active_terminal(size.width, size.height);
        }

        if !app.initial_load_done
            || app.image_statuses.is_none()
            || app
                .active_build
                .as_ref()
                .is_some_and(ActiveBuild::is_running)
            || app
                .lifecycle_modal
                .as_ref()
                .is_some_and(LifecycleModal::is_running)
            || app.active_paste_bridge.is_some()
        {
            app.spinner_tick = app.spinner_tick.wrapping_add(1);
        }

        let terminal_idle_screen =
            app.tab == Tab::Terminal && !app.has_modal_open() && !app.terminals.is_empty();
        if !terminal_idle_screen {
            needs_redraw = true;
        } else if let Some(active) = app.terminals.get(app.active_terminal_idx) {
            if active.take_dirty() {
                needs_redraw = true;
            }
        }

        if needs_redraw {
            terminal.draw(|frame| views::render(frame, app))?;
            needs_redraw = false;
        }

        let poll_timeout = if terminal_idle_screen {
            TERMINAL_POLL_INTERVAL
        } else {
            UI_POLL_INTERVAL
        };

        if event::poll(poll_timeout)? {
            loop {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        needs_redraw = true;
                        if let Some(effect) = app.handle_key(key) {
                            match effect {
                                UiEffect::TriggerRefresh { include_images } => {
                                    worker.trigger_refresh(include_images);
                                }
                                UiEffect::StopContainer(cid) => {
                                    worker.stop_container(cid);
                                }
                                UiEffect::Launch(opts) => {
                                    app.status_message = Some(format!(
                                        "Starting {} container...",
                                        opts.tool.display_name()
                                    ));
                                    let _ = terminal.draw(|frame| views::render(frame, app));
                                    let (rows, cols) = app.terminal_viewport;
                                    match launch_tool_detached(&app.store, &opts, rows, cols) {
                                        Ok(container_id) => {
                                            let ws_disp =
                                                app.store.format_display_path(&opts.workspace);
                                            let ws_short = opts
                                                .workspace
                                                .file_name()
                                                .and_then(|n| n.to_str())
                                                .unwrap_or("ws");
                                            let label =
                                                format!("{}:{ws_short}", opts.tool.ai_name());
                                            app.open_terminal_for_container(
                                                container_id,
                                                None,
                                                label,
                                                ws_disp,
                                                opts.profile,
                                            );
                                            app.refresh_local_config();
                                            worker.trigger_refresh(false);
                                        }
                                        Err(e) => {
                                            app.status_message =
                                                Some(format!("Docker launch failed: {e}"));
                                        }
                                    }
                                }
                                UiEffect::Attach {
                                    container_id,
                                    tmux_session,
                                    label,
                                    workspace_display,
                                    profile,
                                } => {
                                    app.open_terminal_for_container(
                                        container_id,
                                        tmux_session,
                                        label,
                                        workspace_display,
                                        profile,
                                    );
                                    app.refresh_local_config();
                                    worker.trigger_refresh(false);
                                }
                            }
                        }
                    }
                    Event::Resize(w, h) => {
                        app.resize_active_terminal(w, h);
                        needs_redraw = true;
                    }
                    Event::Mouse(mouse) => {
                        if let Ok(size) = terminal.size() {
                            app.handle_mouse(mouse, size.width, size.height);
                            needs_redraw = true;
                        }
                    }
                    Event::Paste(text) => {
                        app.handle_paste(text);
                        needs_redraw = true;
                    }
                    _ => {}
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::{SessionState, TokenUsage};
    use tempfile::TempDir;

    fn dummy_session(tool: SessionTool, id: &str) -> AiSession {
        AiSession {
            tool,
            session_id: id.to_string(),
            custom_title: None,
            slug: None,
            profile: "default".to_string(),
            project_dir_encoded: String::new(),
            container_cwd: Some("/workspace/app".to_string()),
            workspace_name: "app".to_string(),
            host_workspace: None,
            host_workspace_exists: false,
            git_branch: None,
            summary: None,
            first_prompt: Some(format!("Prompt for {id}")),
            last_prompt: None,
            message_count: 1,
            tokens: TokenUsage::default(),
            started_at: None,
            updated_at: None,
            state: SessionState::Idle,
            state_source: StateSource::Transcript,
            live_container: None,
            recent_turns: Vec::new(),
            transcript_path: None,
        }
    }

    #[test]
    fn apply_snapshot_preserves_selected_session_and_group_header_when_order_shifts() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let mut app = App::new(store, tmp.path().to_path_buf(), Tab::Sessions);

        let initial = vec![
            dummy_session(SessionTool::Claude, "s1"),
            dummy_session(SessionTool::Codex, "s2"),
        ];
        app.apply_snapshot(Vec::new(), initial, None);
        // Default Workspace grouping: [Header("/workspace/app"), s1, s2]
        app.sessions_selected = 2; // User highlighted Codex "s2"
        assert_eq!(app.selected_session().unwrap().session_id, "s2");

        // New session arrives at top of same workspace, shifting "s2" from index 2 to index 3
        let updated = vec![
            dummy_session(SessionTool::OpenCode, "s0-new"),
            dummy_session(SessionTool::Claude, "s1"),
            dummy_session(SessionTool::Codex, "s2"),
        ];
        app.apply_snapshot(Vec::new(), updated.clone(), None);
        assert_eq!(app.sessions_selected, 3);
        assert_eq!(app.selected_session().unwrap().session_id, "s2");

        // Highlighting a GroupHeader also stays anchored when a new workspace group inserts above it
        app.sessions_selected = 0; // Header("/workspace/app")
        let mut other_ws = dummy_session(SessionTool::Claude, "other-1");
        other_ws.container_cwd = Some("/workspace/top-ws".to_string());
        other_ws.workspace_name = "top-ws".to_string();
        let mut with_top = vec![other_ws];
        with_top.extend(updated);
        app.apply_snapshot(Vec::new(), with_top, None);

        // Rows are now: [Header("/workspace/top-ws"), other-1, Header("/workspace/app"), ...]
        assert_eq!(app.sessions_selected, 2);
        assert!(matches!(
            app.session_rows().get(app.sessions_selected),
            Some(SessionRow::GroupHeader { key, .. }) if key == "/workspace/app"
        ));
    }

    #[test]
    fn resume_opens_dir_modal_when_host_dir_missing_supports_mkdir_and_preserves_legacy_mount() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let active_dir = home.join("current-project");
        let legacy_host_dir = home.join("IdeaProjects").join("ai-cli-in-docker");
        let deleted_host_dir = home.join("deleted-project");
        std::fs::create_dir_all(&active_dir).unwrap();
        std::fs::create_dir_all(&legacy_host_dir).unwrap();

        let store = ProfileStore::with_home(home.clone());
        let mut app = App::new(store, active_dir.clone(), Tab::Sessions);

        // 1. Unresolved host_workspace (None) -> Enter opens modal instead of silent launch
        let mut unresolved = dummy_session(SessionTool::Codex, "codex-missing");
        unresolved.container_cwd = Some("/workspace/temp2".to_string());
        unresolved.workspace_name = "temp2".to_string();

        // 2. Resolved host_workspace that was deleted from disk -> Enter opens modal
        let mut deleted = dummy_session(SessionTool::OpenCode, "oc-deleted");
        deleted.container_cwd = Some("/workspace/old-oc".to_string());
        deleted.workspace_name = "old-oc".to_string();
        deleted.host_workspace = Some(deleted_host_dir);
        deleted.host_workspace_exists = false;

        // 3. Resolved legacy pre-7b99b7b mount (/workspace/ai-cli-in-docker -> ~/IdeaProjects/ai-cli-in-docker)
        let mut legacy = dummy_session(SessionTool::Claude, "claude-legacy");
        legacy.container_cwd = Some("/workspace/ai-cli-in-docker".to_string());
        legacy.workspace_name = "ai-cli-in-docker".to_string();
        legacy.host_workspace = Some(legacy_host_dir.clone());
        legacy.host_workspace_exists = true;

        app.apply_snapshot(Vec::new(), vec![unresolved, deleted, legacy], None);

        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

        // Grouped by Workspace: [Header(temp2), unresolved, Header(deleted), deleted, Header(legacy), legacy]
        // Selecting index 1 (unresolved): first Enter opens modal, does NOT immediately launch
        app.sessions_selected = 1;
        assert!(app.handle_key(enter).is_none());
        let modal = app.dir_prompt_modal.as_ref().expect("modal should open");
        assert!(matches!(
            &modal.purpose,
            DirPromptPurpose::ResumeSession {
                session_id,
                container_workspace_name,
                ..
            } if session_id == "codex-missing" && container_workspace_name.as_deref() == Some("temp2")
        ));
        assert_eq!(modal.input, "~/current-project");

        // Pressing Enter inside modal confirms active_dir and preserves /workspace/temp2 mount
        match app.handle_key(enter) {
            Some(UiEffect::Launch(opts)) => {
                assert_eq!(opts.workspace, active_dir);
                assert_eq!(opts.resume_session_id.as_deref(), Some("codex-missing"));
                assert_eq!(opts.container_workspace_name.as_deref(), Some("temp2"));
            }
            other => panic!("Expected UiEffect::Launch, got {:?}", other.is_some()),
        }
        assert!(app.dir_prompt_modal.is_none());

        // Selecting index 3 (deleted): Enter opens modal; typing a brand-new dir asks confirm then mkdirs
        app.sessions_selected = 3;
        assert!(app.handle_key(enter).is_none());
        assert!(app.dir_prompt_modal.is_some());

        // Clear input with Ctrl+U and type "~/brand-new-dir"
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in "~/brand-new-dir".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }

        let new_dir = home.join("brand-new-dir");
        assert!(!new_dir.exists());

        // First Enter asks for confirmation without creating yet
        assert!(app.handle_key(enter).is_none());
        assert!(!new_dir.exists());
        assert_eq!(
            app.dir_prompt_modal
                .as_ref()
                .and_then(|m| m.confirm_create_path.as_deref()),
            Some(new_dir.as_path())
        );

        // Second Enter creates the directory and launches
        match app.handle_key(enter) {
            Some(UiEffect::Launch(opts)) => {
                assert!(new_dir.is_dir());
                assert_eq!(opts.workspace, new_dir);
                assert_eq!(opts.resume_session_id.as_deref(), Some("oc-deleted"));
                assert_eq!(opts.container_workspace_name.as_deref(), Some("old-oc"));
            }
            other => panic!("Expected UiEffect::Launch, got {:?}", other.is_some()),
        }

        // Selecting index 5 (resolved legacy): 'w' opens modal on demand, Esc cancels cleanly
        app.sessions_selected = 5;
        assert!(app
            .handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE))
            .is_none());
        assert!(app.dir_prompt_modal.is_some());
        assert!(app.handle_key(esc).is_none());
        assert!(app.dir_prompt_modal.is_none());

        // Pressing Enter on index 5 launches directly in legacy_host_dir preserving container mount
        match app.handle_key(enter) {
            Some(UiEffect::Launch(opts)) => {
                assert_eq!(opts.workspace, legacy_host_dir);
                assert_eq!(opts.resume_session_id.as_deref(), Some("claude-legacy"));
                assert_eq!(
                    opts.container_workspace_name.as_deref(),
                    Some("ai-cli-in-docker")
                );
            }
            other => panic!("Expected UiEffect::Launch, got {:?}", other.is_some()),
        }
    }

    #[test]
    fn resume_modal_supports_tab_autocomplete_and_ctrl_b_directory_picker() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let active_dir = home.join("current");
        let picked_dir = home.join("projects").join("target-repo");
        std::fs::create_dir_all(&active_dir).unwrap();
        std::fs::create_dir_all(&picked_dir).unwrap();

        let store = ProfileStore::with_home(home.clone());
        let mut app = App::new(store, active_dir, Tab::Sessions);

        let mut sess = dummy_session(SessionTool::Claude, "sess-browse");
        sess.container_cwd = Some("/workspace/Volumes-Lexar".to_string());
        sess.workspace_name = "Volumes-Lexar".to_string();
        app.apply_snapshot(Vec::new(), vec![sess], None);

        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        // Row 0 is GroupHeader("/workspace/Volumes-Lexar"), row 1 is sess-browse
        app.sessions_selected = 1;
        assert!(app.handle_key(enter).is_none());

        // Clear input, type "~/proj", press Tab -> autocompletes to "~/projects/"
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in "~/proj".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.dir_prompt_modal.as_ref().unwrap().input, "~/projects/");

        // Press Ctrl+B -> opens DirPicker at ~/projects
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        let picker = app
            .dir_prompt_modal
            .as_ref()
            .unwrap()
            .dir_picker
            .as_ref()
            .expect("DirPicker should be open");
        assert_eq!(picker.current_dir, home.join("projects"));

        // Type "targ" to filter -> Space picks ~/projects/target-repo and returns to input view
        for ch in "targ".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        let modal = app.dir_prompt_modal.as_ref().unwrap();
        assert!(modal.dir_picker.is_none());
        assert_eq!(modal.input, "~/projects/target-repo");

        // Pressing Enter now launches with picked_dir mounted at /workspace/Volumes-Lexar
        match app.handle_key(enter) {
            Some(UiEffect::Launch(opts)) => {
                assert_eq!(opts.workspace, picked_dir);
                assert_eq!(
                    opts.container_workspace_name.as_deref(),
                    Some("Volumes-Lexar")
                );
            }
            other => panic!("Expected UiEffect::Launch, got {:?}", other.is_some()),
        }
    }

    #[test]
    fn workspaces_tab_tracks_and_toggles_claude_hooks_per_profile() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("repo");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        store.ensure_profile_dirs("default").unwrap();
        store.ensure_profile_dirs("work").unwrap();

        let mut app = App::new(store, ws, Tab::Workspaces);
        assert!(!app.profile_has_hooks("default"));
        assert!(!app.profile_has_hooks("work"));
        assert_eq!(app.hooks_enabled_count(), 0);

        // Focus Profiles pane, select "work", press 'H' to enable hooks only for "work"
        app.workspace_pane = WorkspacePane::Profiles;
        let work_idx = app.profiles.iter().position(|p| p == "work").unwrap();
        app.profiles_selected = work_idx;

        let effect = app.handle_key(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
        assert!(matches!(effect, Some(UiEffect::TriggerRefresh { .. })));
        assert!(!app.profile_has_hooks("default"));
        assert!(app.profile_has_hooks("work"));
        assert_eq!(app.hooks_enabled_count(), 1);
    }

    #[test]
    fn sessions_and_recents_grouping_collapse_fold_and_pane_switching() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws1 = home.join("IdeaProjects").join("alpha");
        let ws2 = home.join("Lab").join("beta");
        std::fs::create_dir_all(&ws1).unwrap();
        std::fs::create_dir_all(&ws2).unwrap();

        let store = ProfileStore::with_home(home);
        store.set_active_profile("default", Some(&ws1)).unwrap();
        store.set_project_profile(&ws2, "work").unwrap();
        store.set_project_last_used(&ws1, 200).unwrap();
        store.set_project_last_used(&ws2, 300).unwrap();

        // --- Tab 2: AI Sessions ---
        let mut app = App::new(store, ws1.clone(), Tab::Sessions);
        let mut s1 = dummy_session(SessionTool::Claude, "c1");
        s1.host_workspace = Some(ws1.clone());
        s1.host_workspace_exists = true;
        let mut s2 = dummy_session(SessionTool::Codex, "x1");
        s2.profile = "work".to_string();
        s2.host_workspace = Some(ws2.clone());
        s2.host_workspace_exists = true;
        app.apply_snapshot(Vec::new(), vec![s1, s2], None);

        // Default Workspace grouping: 2 headers + 2 sessions = 4 rows
        assert_eq!(app.session_group_by, SessionGroupBy::Workspace);
        assert_eq!(app.session_rows().len(), 4);

        // Left on child session (idx 1) jumps to parent header (idx 0); second Left collapses it
        app.sessions_selected = 1;
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.sessions_selected, 0);
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.session_rows().len(), 3);

        // Right expands it again
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.session_rows().len(), 4);

        // 'z' collapses all groups -> 2 headers only; second 'z' expands all -> 4 rows
        app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
        assert_eq!(app.session_rows().len(), 2);
        app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
        assert_eq!(app.session_rows().len(), 4);

        // 'g' cycles Workspace -> Profile -> Tool -> Flat
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        assert_eq!(app.session_group_by, SessionGroupBy::Profile);
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        assert_eq!(app.session_group_by, SessionGroupBy::Tool);
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        assert_eq!(app.session_group_by, SessionGroupBy::Flat);
        assert_eq!(app.session_rows().len(), 2);

        // --- Tab 3: Recent Projects ---
        app.tab = Tab::Workspaces;
        app.workspace_pane = WorkspacePane::Recents;
        assert_eq!(app.recent_group_by, RecentGroupBy::Profile);
        // 2 profile headers (default pinned first, work second) + 2 projects = 4 rows
        assert_eq!(app.recent_rows().len(), 4);

        // Enter on GroupHeader (idx 0) collapses it -> 3 rows
        app.recents_selected = 0;
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.recent_rows().len(), 3);

        // Right on collapsed GroupHeader expands it (stays on Recents); second Right switches to Profiles pane
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.recent_rows().len(), 4);
        assert_eq!(app.workspace_pane, WorkspacePane::Recents);
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.workspace_pane, WorkspacePane::Profiles);

        // Left from Profiles returns to Recents; 'g' switches to ParentDir -> Flat
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.workspace_pane, WorkspacePane::Recents);
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        assert_eq!(app.recent_group_by, RecentGroupBy::ParentDir);
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        assert_eq!(app.recent_group_by, RecentGroupBy::Flat);
        assert_eq!(app.recent_rows().len(), 2);
    }

    #[test]
    fn launch_tab_select_workspace_and_profile_picker_modals_work() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let start_dir = home.join("start-proj");
        let work_dir = home.join("work-proj");
        std::fs::create_dir_all(&start_dir).unwrap();
        std::fs::create_dir_all(&work_dir).unwrap();

        let store = ProfileStore::with_home(home.clone());
        store.ensure_profile_dirs("default").unwrap();
        store.ensure_profile_dirs("work").unwrap();
        store.set_project_profile(&work_dir, "work").unwrap();

        let mut app = App::new(store, start_dir, Tab::Launch);
        assert_eq!(app.active_profile, "default");

        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);

        // 1. Press 'w' -> opens SelectWorkspace modal; typing "~/work-proj" switches workspace & mapped profile
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        assert!(matches!(
            app.dir_prompt_modal.as_ref().map(|m| &m.purpose),
            Some(DirPromptPurpose::SelectWorkspace)
        ));
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in "~/work-proj".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert!(app.handle_key(enter).is_none());
        assert!(app.dir_prompt_modal.is_none());
        assert_eq!(app.active_workspace, work_dir);
        assert_eq!(app.active_profile, "work");

        // 2. Press 'w' and enter a brand-new folder -> two Enters create it & preserve current profile ("work")
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in "~/fresh-proj".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        let fresh_dir = home.join("fresh-proj");
        assert!(app.handle_key(enter).is_none());
        assert!(!fresh_dir.exists());
        assert!(app.handle_key(enter).is_none());
        assert!(fresh_dir.is_dir());
        assert_eq!(app.active_workspace, fresh_dir);
        assert_eq!(app.active_profile, "work");

        // 3. Press 'p' -> opens ProfilePickerModal; 'H' toggles hooks; Enter switches to "default"; 'n' opens creator
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(app.profile_picker_modal.is_some());
        let effect = app.handle_key(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT));
        assert!(matches!(effect, Some(UiEffect::TriggerRefresh { .. })));
        assert!(app.profile_has_hooks("work"));

        // Move selection to "default" (idx 0) and press Enter
        app.profile_picker_modal.as_mut().unwrap().selected = 0;
        app.handle_key(enter);
        assert!(app.profile_picker_modal.is_none());
        assert_eq!(app.active_profile, "default");

        // Re-open with 'p' and press 'n' -> transitions to creating_profile_input
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(app.profile_picker_modal.is_none());
        assert!(app.creating_profile_input.is_some());
    }

    #[test]
    fn build_modal_picker_log_scroll_background_and_repo_selection() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("app");
        let fake_repo = home.join("my-ai-repo");
        let bad_dir = home.join("not-a-repo");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&fake_repo).unwrap();
        std::fs::create_dir_all(&bad_dir).unwrap();
        std::fs::write(fake_repo.join("Dockerfile.claude"), "FROM ubuntu:24.04\n").unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store, ws, Tab::Launch);

        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);

        // Press 'b' -> opens BuildModal with no_cache == true
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        assert!(
            app.build_modal
                .as_ref()
                .expect("BuildModal should open")
                .no_cache
        );

        // Press 'c' -> toggles no_cache off; Space toggles it back on
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert!(!app.build_modal.as_ref().unwrap().no_cache);
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert!(app.build_modal.as_ref().unwrap().no_cache);

        // Press 'd' -> opens DirPromptModal(SelectRepoDir)
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert!(matches!(
            app.dir_prompt_modal.as_ref().map(|m| &m.purpose),
            Some(DirPromptPurpose::SelectRepoDir { .. })
        ));

        // Entering a dir without Dockerfile.claude shows an inline error
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in "~/not-a-repo".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(enter);
        assert!(app
            .dir_prompt_modal
            .as_ref()
            .and_then(|m| m.error.as_deref())
            .unwrap_or("")
            .contains("Dockerfile.claude"));

        // Entering valid fake_repo saves it and re-opens BuildModal with fake_repo
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for ch in "~/my-ai-repo".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(enter);
        assert!(app.dir_prompt_modal.is_none());
        assert_eq!(
            app.build_modal.as_ref().and_then(|m| m.repo_dir.as_deref()),
            Some(fake_repo.as_path())
        );
        app.handle_key(esc);
        assert!(app.build_modal.is_none());

        // Simulate an active running build log modal: scroll, background with Esc, reopen with 'b', finish
        app.active_build = Some(ActiveBuild {
            targets: vec![Tool::Claude],
            current_index: 0,
            current_tool: Tool::Claude,
            no_cache: true,
            repo_dir: fake_repo,
            lines: vec!["line 1".into(), "line 2".into(), "line 3".into()],
            scroll_from_bottom: 0,
            visible: true,
            finished: None,
            runner: None,
        });

        // Scroll up -> disables follow_tail; new line keeps viewport anchored; End re-enables tail follow
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(app.active_build.as_ref().unwrap().scroll_from_bottom, 1);
        app.active_build
            .as_mut()
            .unwrap()
            .apply_event(BuildEvent::LogLine("line 4".into()));
        assert_eq!(app.active_build.as_ref().unwrap().scroll_from_bottom, 2);
        app.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        assert_eq!(app.active_build.as_ref().unwrap().scroll_from_bottom, 0);

        // Esc while running minimizes to background (does not discard build)
        app.handle_key(esc);
        assert!(!app.active_build.as_ref().unwrap().visible);

        // Pressing 'b' from Tab 2 re-opens the live build log modal
        app.tab = Tab::Sessions;
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        assert!(app.active_build.as_ref().unwrap().visible);

        // AllFinished marks build complete; Enter dismisses finished modal
        let completed = app
            .active_build
            .as_mut()
            .unwrap()
            .apply_event(BuildEvent::AllFinished {
                succeeded: vec![Tool::Claude],
                failed: Vec::new(),
                cancelled: false,
            });
        assert!(completed);
        assert!(!app.active_build.as_ref().unwrap().is_running());
        app.handle_key(enter);
        assert!(app.active_build.is_none());
    }

    #[test]
    fn embedded_terminal_tab_toggles_switches_forwards_keys_and_cleans_up_on_exit() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("demo");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store, ws.clone(), Tab::Sessions);

        // Spawn two lightweight interactive PTYs (with an explicit READY signal so ConPTY/sh is reading stdin before input)
        #[cfg(windows)]
        let cmd1 = {
            let mut c = portable_pty::CommandBuilder::new("cmd");
            c.args(["/C", "echo READY& set /p _=& exit 0"]);
            c
        };
        #[cfg(not(windows))]
        let cmd1 = {
            let mut c = portable_pty::CommandBuilder::new("sh");
            c.args(["-c", "printf 'READY\\r\\n'; IFS= read -r _; exit 0"]);
            c
        };
        let term1 = EmbeddedTerminal::spawn_command(
            1,
            "ctr-1".into(),
            "claude:demo".into(),
            "~/demo".into(),
            "default".into(),
            None,
            cmd1,
            24,
            80,
        )
        .unwrap();

        let mut cmd2 = portable_pty::CommandBuilder::new("cat");
        cmd2.arg("-");
        let term2 = EmbeddedTerminal::spawn_command(
            2,
            "ctr-2".into(),
            "codex:demo".into(),
            "~/demo".into(),
            "default".into(),
            None,
            cmd2,
            24,
            80,
        )
        .unwrap();

        app.terminals.push(term1);
        app.terminals.push(term2);
        app.active_terminal_idx = 0;
        app.switch_tab(Tab::Terminal);

        // Wait until term1 prints READY so Windows ConPTY/MSYS startup never drops early keystrokes
        let ready_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < ready_deadline {
            let ready = app.terminals[0]
                .parser
                .lock()
                .map(|p| p.screen().contents().contains("READY"))
                .unwrap_or(false);
            if ready {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            app.terminals[0]
                .parser
                .lock()
                .map(|p| p.screen().contents().contains("READY"))
                .unwrap_or(false),
            "expected term1 to print READY before sending input"
        );

        // Pressing Esc or '1' inside active Terminal tab must NOT leave Tab::Terminal (forwarded to PTY)
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        assert_eq!(app.tab, Tab::Terminal);

        // F11 / Ctrl+PgDn switches between open terminal tabs; Ctrl+PgUp switches back
        app.handle_key(KeyEvent::new(KeyCode::F(11), KeyModifiers::NONE));
        assert_eq!(app.active_terminal_idx, 1);
        app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::CONTROL));
        assert_eq!(app.active_terminal_idx, 0);

        // Ctrl+\ returns to prev_manager_tab (Tab::Sessions) leaving terminals alive; F12 returns to Terminal.
        // Test both Char('\\') (CSI-u/Windows) and Char('4') (crossterm Unix raw 0x1c).
        app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::CONTROL));
        assert_eq!(app.tab, Tab::Sessions);
        assert_eq!(app.terminals.len(), 2);
        app.handle_key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
        assert_eq!(app.tab, Tab::Terminal);
        app.handle_key(KeyEvent::new(KeyCode::Char('\\'), KeyModifiers::CONTROL));
        assert_eq!(app.tab, Tab::Sessions);
        app.handle_key(KeyEvent::new(KeyCode::F(12), KeyModifiers::NONE));
        assert_eq!(app.tab, Tab::Terminal);

        // Send Enter to term1 -> exits cleanly (exit code 0) -> poll_terminals removes tab 0
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let exit_deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < exit_deadline {
            if app.poll_terminals() && app.terminals.len() == 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            app.terminals.len(),
            1,
            "expected term1 to exit cleanly; exited={:?}, exit_code={:?}",
            app.terminals.first().map(|t| t.is_exited()),
            app.terminals.first().and_then(|t| t.exit_code),
        );
        assert_eq!(app.terminals[0].container_id, "ctr-2");

        // Ctrl+Alt+W closes remaining terminal tab & returns to prev_manager_tab (Sessions)
        app.handle_key(KeyEvent::new(
            KeyCode::Char('w'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert!(app.terminals.is_empty());
        assert_eq!(app.tab, Tab::Sessions);
    }

    #[test]
    fn enter_on_live_session_attaches_while_offline_resumes_in_new_container() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("app");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store, ws.clone(), Tab::Sessions);

        let mut live = dummy_session(SessionTool::Claude, "sess-live");
        live.host_workspace = Some(ws.clone());
        live.host_workspace_exists = true;
        live.state_source = StateSource::Transcript;
        live.live_container = Some(RunningContainer {
            id: "ctr-live-1".into(),
            name: "ai-claude-app".into(),
            image: "ai-claude:latest".into(),
            status: "Up 2 minutes".into(),
            tool: Some("claude".into()),
            profile: Some("default".into()),
            workspace: Some(ws.display().to_string()),
            workspace_name: Some("app".into()),
            session_id: Some("sess-live".into()),
            ssh_enabled: None,
            extra_mounts: Vec::new(),
        });

        let mut offline = dummy_session(SessionTool::Claude, "sess-offline");
        offline.host_workspace = Some(ws.clone());
        offline.host_workspace_exists = true;
        offline.state_source = StateSource::Transcript;

        app.apply_snapshot(Vec::new(), vec![live, offline], None);
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);

        // Select live session (row 1 after workspace group header)
        app.sessions_selected = 1;
        assert_eq!(app.selected_session().unwrap().session_id, "sess-live");
        assert!(matches!(
            app.handle_key(enter),
            Some(UiEffect::Attach { container_id, .. }) if container_id == "ctr-live-1"
        ));

        // Pressing 'A' on live session still launches a new container explicitly in Auto mode
        assert!(matches!(
            app.handle_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT)),
            Some(UiEffect::Launch(opts)) if opts.tool == Tool::ClaudeAuto && opts.resume_session_id.as_deref() == Some("sess-live")
        ));

        // Select offline session (row 2) -> Enter spawns & resumes container
        app.sessions_selected = 2;
        assert_eq!(app.selected_session().unwrap().session_id, "sess-offline");
        assert!(matches!(
            app.handle_key(enter),
            Some(UiEffect::Launch(opts)) if opts.resume_session_id.as_deref() == Some("sess-offline")
        ));
    }

    #[test]
    fn terminal_switcher_modal_opens_steps_jumps_by_number_and_direct_cycles() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("demo");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store, ws.clone(), Tab::Sessions);

        // No open terminals yet -> F8 sets helpful status without opening modal
        app.handle_key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_none());
        assert!(app
            .status_message
            .as_deref()
            .unwrap()
            .contains("No open terminal"));

        for idx in 1..=3 {
            let mut cmd = portable_pty::CommandBuilder::new("cat");
            cmd.arg("-");
            let term = EmbeddedTerminal::spawn_command(
                idx,
                format!("ctr-{idx}"),
                format!("claude:ws{idx}"),
                format!("~/ws{idx}"),
                "default".into(),
                None,
                cmd,
                24,
                80,
            )
            .unwrap();
            app.terminals.push(term);
        }
        app.active_terminal_idx = 0;
        app.switch_tab(Tab::Terminal);

        // Direct cycling inside Tab 4: Ctrl+6 / F11 / Alt+Right (next) & F10 / Ctrl+2 (0x00) / Alt+Left / Ctrl+PgUp (prev)
        app.handle_key(KeyEvent::new(KeyCode::Char('6'), KeyModifiers::CONTROL));
        assert_eq!(app.active_terminal_idx, 1);
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::ALT));
        assert_eq!(app.active_terminal_idx, 2);
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::ALT));
        assert_eq!(app.active_terminal_idx, 0);
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::ALT));
        assert_eq!(app.active_terminal_idx, 2);
        app.handle_key(KeyEvent::new(KeyCode::F(10), KeyModifiers::NONE));
        assert_eq!(app.active_terminal_idx, 1);
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL));
        assert_eq!(app.active_terminal_idx, 0);
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::CONTROL));
        assert_eq!(app.active_terminal_idx, 2);
        app.handle_key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::CONTROL));
        assert_eq!(app.active_terminal_idx, 1);
        app.handle_key(KeyEvent::new(KeyCode::Null, KeyModifiers::CONTROL));
        assert_eq!(app.active_terminal_idx, 0);
        app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::CONTROL));
        assert_eq!(app.active_terminal_idx, 2);
        app.active_terminal_idx = 0;

        // Ctrl+] and raw 0x1d (Ctrl+5) must NOT open the switcher on Tab 4 so Claude Code receives Ctrl+]
        app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        assert!(app.terminal_switcher_modal.is_none());
        app.handle_key(KeyEvent::new(KeyCode::Char('5'), KeyModifiers::CONTROL));
        assert!(app.terminal_switcher_modal.is_none());

        // F8 opens switcher highlighting the currently active terminal (0)
        app.handle_key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE));
        assert_eq!(app.terminal_switcher_modal.as_ref().unwrap().selected, 0);

        // Stepping via F8 / Ctrl+Q / Tab / Shift+Tab wraps cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert_eq!(app.terminal_switcher_modal.as_ref().unwrap().selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.terminal_switcher_modal.as_ref().unwrap().selected, 2);
        app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(app.terminal_switcher_modal.as_ref().unwrap().selected, 1);

        // Enter selects idx 1 and closes modal
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_none());
        assert_eq!(app.active_terminal_idx, 1);
        assert_eq!(app.tab, Tab::Terminal);

        // Switch back to Sessions via Ctrl+\, open switcher with Ctrl+Q, and jump directly to tab 3 via '3'
        app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::CONTROL));
        assert_eq!(app.tab, Tab::Sessions);
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL));
        assert_eq!(app.terminal_switcher_modal.as_ref().unwrap().selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_none());
        assert_eq!(app.tab, Tab::Terminal);
        assert_eq!(app.active_terminal_idx, 2);

        // Plain 'q' on Sessions tab still triggers quit, NOT switcher
        app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::CONTROL));
        assert_eq!(app.tab, Tab::Sessions);
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert!(app.should_quit || app.lifecycle_modal.is_some());
        app.should_quit = false;
        app.lifecycle_modal = None;

        // Esc dismisses switcher without changing active tab
        app.handle_key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_none());
        assert_eq!(app.active_terminal_idx, 2);

        // Verify per-tab live session state correlation by container ID prefix
        let mut sess = dummy_session(SessionTool::Claude, "s-perm");
        sess.state = SessionState::WaitingPermission {
            tool: Some("Bash".into()),
            message: None,
        };
        sess.live_container = Some(RunningContainer {
            id: "ctr-2-full-hash".into(),
            name: "ai-claude-ws2".into(),
            image: "ai-claude:latest".into(),
            status: "Up 1m".into(),
            tool: Some("claude".into()),
            profile: Some("default".into()),
            workspace: Some(ws.display().to_string()),
            workspace_name: Some("demo".into()),
            session_id: Some("s-perm".into()),
            ssh_enabled: None,
            extra_mounts: Vec::new(),
        });
        app.all_sessions = vec![sess];
        let matched = app.session_for_terminal(&app.terminals[1]).unwrap();
        assert!(matches!(
            matched.state,
            SessionState::WaitingPermission {
                tool: Some(ref tool),
                ..
            } if tool == "Bash"
        ));
    }

    #[test]
    fn mouse_wheel_scrolls_lists_modals_tab4_and_f9_toggles_capture() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("demo");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store, ws.clone(), Tab::Sessions);
        assert!(app.mouse_capture_enabled);

        let s1 = dummy_session(SessionTool::Claude, "s1");
        let s2 = dummy_session(SessionTool::Codex, "s2");
        app.apply_snapshot(Vec::new(), vec![s1, s2], None);
        // Row 0 is GroupHeader, row 1 is s1, row 2 is s2
        app.sessions_selected = 1;

        let wheel_down = MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        };
        let wheel_up = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 10,
            row: 5,
            modifiers: KeyModifiers::NONE,
        };

        // Wheel on Tab::Sessions moves list selection
        app.handle_mouse(wheel_down, 100, 30);
        assert_eq!(app.sessions_selected, 2);
        app.handle_mouse(wheel_up, 100, 30);
        assert_eq!(app.sessions_selected, 1);

        // Wheel inside ActiveBuild log modal scrolls log lines
        let mut build = ActiveBuild {
            targets: vec![Tool::Claude],
            current_index: 0,
            current_tool: Tool::Claude,
            no_cache: true,
            repo_dir: ws.clone(),
            lines: Vec::new(),
            scroll_from_bottom: 0,
            visible: true,
            finished: None,
            runner: None,
        };
        for i in 0..20 {
            build.push_line(format!("step {i}"));
        }
        app.active_build = Some(build);
        app.handle_mouse(wheel_up, 100, 30);
        assert_eq!(app.active_build.as_ref().unwrap().scroll_from_bottom, 3);
        app.handle_mouse(wheel_down, 100, 30);
        assert_eq!(app.active_build.as_ref().unwrap().scroll_from_bottom, 0);
        app.active_build = None;

        // Open terminal in Tab 4 with >30 lines of output, then scroll vt100 buffer via wheel & Shift+PgUp
        let mut cmd = portable_pty::CommandBuilder::new("cat");
        cmd.arg("-");
        let term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-m1".into(),
            "claude:demo".into(),
            "~/demo".into(),
            "default".into(),
            None,
            cmd,
            28,
            100,
        )
        .unwrap();
        {
            let mut p = term.parser.lock().unwrap();
            let mut lines = String::new();
            for i in 1..=100 {
                lines.push_str(&format!("msg {i}\r\n"));
            }
            p.process(lines.as_bytes());
        }
        app.terminals.push(term);
        app.switch_tab(Tab::Terminal);

        // Verify 3-line top + 1-line bottom chrome leaves frame_height - 4 PTY rows
        app.resize_active_terminal(100, 30);
        assert_eq!(app.terminal_viewport, (26, 100));

        // Scrolling on row 2 (third row of 3-line top tabs bar) is ignored
        let tab_bar_wheel = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 10,
            row: 2,
            modifiers: KeyModifiers::NONE,
        };
        app.handle_mouse(tab_bar_wheel, 100, 30);
        assert_eq!(app.terminals[0].scrollback_offset(), 0);

        app.handle_mouse(wheel_up, 100, 30);
        assert_eq!(app.terminals[0].scrollback_offset(), 3);
        app.handle_key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::SHIFT));
        assert!(app.terminals[0].scrollback_offset() > 3);

        // F9 toggles mouse_capture_enabled off (preserving host selection); Ctrl+_ (Ctrl+'7') toggles back on
        app.handle_key(KeyEvent::new(KeyCode::F(9), KeyModifiers::NONE));
        assert!(!app.mouse_capture_enabled);
        let before = app.terminals[0].scrollback_offset();
        app.handle_mouse(wheel_down, 100, 30);
        assert_eq!(app.terminals[0].scrollback_offset(), before);

        app.handle_key(KeyEvent::new(KeyCode::Char('7'), KeyModifiers::CONTROL));
        assert!(app.mouse_capture_enabled);
        app.handle_mouse(wheel_down, 100, 30);
        assert_eq!(app.terminals[0].scrollback_offset(), before - 3);
    }

    #[test]
    fn options_modal_cycles_quit_behavior_and_quit_executes_immediately() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("demo");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store.clone(), ws.clone(), Tab::Launch);
        assert_eq!(app.options.quit_behavior, QuitBehavior::StopAndSave);
        assert!(app.options.auto_restore_on_launch);
        assert!(app.options.reopen_terminals_on_restore);

        // Provide one live running container + matched session
        let container = RunningContainer {
            id: "ctr-live-q".into(),
            name: "ai-claude-demo".into(),
            image: "my-claude-image:latest".into(),
            status: "Up 3m".into(),
            tool: Some("claude-auto".into()),
            profile: Some("default".into()),
            workspace: Some(ws.display().to_string()),
            workspace_name: Some("demo".into()),
            session_id: Some("sess-q1".into()),
            ssh_enabled: None,
            extra_mounts: Vec::new(),
        };
        let mut sess = dummy_session(SessionTool::Claude, "sess-q1");
        sess.host_workspace = Some(ws);
        sess.host_workspace_exists = true;
        sess.live_container = Some(container.clone());
        app.apply_snapshot(vec![container], vec![sess], None);

        // Open Options modal ('o'), cycle row 0 forward/backward and toggle row 1
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
        assert!(app.options_modal.is_some());

        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.options.quit_behavior, QuitBehavior::KeepRunning);
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(app.options.quit_behavior, QuitBehavior::StopNoSave);
        assert_eq!(store.load_options().quit_behavior, QuitBehavior::StopNoSave);
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.options.quit_behavior, QuitBehavior::KeepRunning);

        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(
            app.options.launch_session_mode,
            SessionStartMode::ContinueRecent
        );
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert!(!app.options.auto_restore_on_launch);
        // Move to row 4 (Recent projects limit): default 100 -> 200 -> 100 -> 50 -> 30
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.options.max_recents, 100);
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.options.max_recents, 200);
        assert_eq!(store.load_options().max_recents, 200);
        assert_eq!(app.store.max_recents, 200);
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        assert_eq!(app.options.max_recents, 50);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.options_modal.is_none());

        // Mode b) KeepRunning -> 'q' quits immediately with no modal and no snapshot saved
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert!(app.should_quit);
        assert!(app.lifecycle_modal.is_none());
        assert!(store.load_suspended_snapshot().is_none());

        // Mode c) StopNoSave -> 'q' immediately starts Suspending with saving=false and no snapshot
        app.should_quit = false;
        app.options.quit_behavior = QuitBehavior::StopNoSave;
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert!(matches!(
            app.lifecycle_modal,
            Some(LifecycleModal::Suspending { saving: false, .. })
        ));
        assert!(store.load_suspended_snapshot().is_none());

        // Wait briefly for docker stop worker in test env and verify mode a) StopAndSave writes snapshot
        app.lifecycle_modal = None;
        app.should_quit = false;
        app.options.quit_behavior = QuitBehavior::StopAndSave;
        app.handle_key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE));
        assert!(matches!(
            app.lifecycle_modal,
            Some(LifecycleModal::Suspending { saving: true, .. })
        ));
        let snap = store
            .load_suspended_snapshot()
            .expect("StopAndSave must persist suspended snapshot immediately");
        assert_eq!(snap.sessions.len(), 1);
        assert_eq!(snap.sessions[0].tool_id, "claude-auto");
    }

    #[test]
    fn startup_restore_prompt_triggers_when_auto_restore_disabled_and_clears_on_discard() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("demo");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        store
            .save_options(&AppOptions {
                quit_behavior: QuitBehavior::StopAndSave,
                launch_session_mode: SessionStartMode::New,
                auto_restore_on_launch: false,
                reopen_terminals_on_restore: true,
                max_recents: 100,
                terminal_refresh_mode: TerminalRefreshMode::Balanced,
                notifications: crate::config::NotificationOptions::default(),
            })
            .unwrap();
        store
            .save_suspended_snapshot(&SuspendedSnapshot {
                saved_at_epoch: 1_760_000_000,
                sessions: vec![SuspendedSession {
                    container_id: "ctr-saved".into(),
                    container_name: "ai-claude-demo".into(),
                    tool_id: "claude".into(),
                    profile: "default".into(),
                    workspace: ws.clone(),
                    workspace_name: "demo".into(),
                    container_workspace_name: None,
                    session_id: Some("sess-saved".into()),
                    session_name: Some("work-task".into()),
                    ssh_agent_enabled: false,
                    extra_mounts: Vec::new(),
                    was_attached_in_terminal: true,
                    was_active_terminal: true,
                }],
            })
            .unwrap();

        let mut app = App::new(store.clone(), ws, Tab::Launch);
        app.check_startup_restore();
        assert!(matches!(
            app.lifecycle_modal,
            Some(LifecycleModal::RestorePrompt { .. })
        ));

        // Pressing 'x' discards snapshot cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(app.lifecycle_modal.is_none());
        assert!(app.saved_snapshot.is_none());
        assert!(store.load_suspended_snapshot().is_none());
    }

    #[test]
    fn launch_tab_toggles_and_persists_session_start_mode() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("demo");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store.clone(), ws, Tab::Launch);
        assert_eq!(app.options.launch_session_mode, SessionStartMode::New);

        // Launching on Tab 1 defaults to SessionStartMode::New
        assert!(matches!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Some(UiEffect::Launch(opts)) if opts.start_mode == SessionStartMode::New && opts.resume_session_id.is_none()
        ));

        // Pressing 'c' toggles to ContinueRecent and persists to options.json
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(
            app.options.launch_session_mode,
            SessionStartMode::ContinueRecent
        );
        assert_eq!(
            store.load_options().launch_session_mode,
            SessionStartMode::ContinueRecent
        );

        // Launching now uses ContinueRecent
        assert!(matches!(
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
            Some(UiEffect::Launch(opts)) if opts.start_mode == SessionStartMode::ContinueRecent
        ));

        // Right/Left arrows also toggle cleanly back to New
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.options.launch_session_mode, SessionStartMode::New);
    }

    #[test]
    fn terminal_switcher_s_opens_ssh_restart_confirm_and_cancels_cleanly() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("demo");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store.clone(), ws.clone(), Tab::Terminal);

        let mut cmd = portable_pty::CommandBuilder::new("cat");
        cmd.arg("-");
        let term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-ssh-1".into(),
            "claude:demo".into(),
            "~/demo".into(),
            "default".into(),
            None,
            cmd,
            24,
            80,
        )
        .unwrap();
        app.terminals.push(term);

        let ctr = RunningContainer {
            id: "ctr-ssh-1".into(),
            name: "ai-claude-demo".into(),
            image: "my-claude-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("claude-auto".into()),
            profile: Some("default".into()),
            workspace: Some(ws.display().to_string()),
            workspace_name: Some("demo".into()),
            session_id: Some("sess-ssh-99".into()),
            ssh_enabled: Some(false),
            extra_mounts: Vec::new(),
        };
        let mut sess = dummy_session(SessionTool::Claude, "sess-ssh-99");
        sess.host_workspace = Some(ws.clone());
        sess.host_workspace_exists = true;
        sess.live_container = Some(ctr.clone());
        app.apply_snapshot(vec![ctr], vec![sess], None);

        assert!(!app.terminal_ssh_enabled(&app.terminals[0]));

        // Ctrl+] / Ctrl+5 must pass through untouched in Tab 4
        app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::CONTROL));
        assert!(!app.has_modal_open());
        app.handle_key(KeyEvent::new(KeyCode::Char('5'), KeyModifiers::CONTROL));
        assert!(!app.has_modal_open());

        // F8 opens terminal switcher, 's' opens RestartSshConfirm targeting ON
        app.handle_key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_some());

        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_none());
        match &app.lifecycle_modal {
            Some(LifecycleModal::RestartSshConfirm {
                terminal_idx,
                entry,
                target_enable,
            }) => {
                assert_eq!(*terminal_idx, 0);
                assert!(*target_enable);
                assert_eq!(entry.session_id.as_deref(), Some("sess-ssh-99"));
                assert_eq!(entry.tool_id, "claude-auto");
            }
            _ => panic!("expected RestartSshConfirm modal"),
        }

        // Esc cancels cleanly without modifying workspace SSH config or removing terminal
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.lifecycle_modal.is_none());
        assert_eq!(app.terminals.len(), 1);
        assert!(!store.should_mount_ssh_agent(&ws));
    }

    #[test]
    fn tab3_s_opens_project_scoped_sessions_and_p_or_esc_clears_scope() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let proj_a = home.join("alpha-api");
        let proj_b = home.join("beta-web");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();

        let store = ProfileStore::with_home(home);
        store.update_recents("default", &proj_a).unwrap();
        store.update_recents("default", &proj_b).unwrap();

        let mut app = App::new(store.clone(), proj_b.clone(), Tab::Workspaces);
        app.recent_group_by = RecentGroupBy::Flat;

        let mut s_a1 = dummy_session(SessionTool::Claude, "sess-a1");
        s_a1.host_workspace = Some(proj_a.clone());
        s_a1.workspace_name = store.unique_workspace_name(&proj_a);
        s_a1.host_workspace_exists = true;

        let mut s_b1 = dummy_session(SessionTool::Codex, "sess-b1");
        s_b1.host_workspace = Some(proj_b.clone());
        s_b1.workspace_name = store.unique_workspace_name(&proj_b);
        s_b1.host_workspace_exists = true;

        app.apply_snapshot(Vec::new(), vec![s_a1, s_b1], None);
        assert_eq!(app.project_session_counts(&proj_a), (1, 0));
        assert_eq!(app.project_session_counts(&proj_b), (1, 0));

        // Select proj_a in Tab 3 recent projects list and press 's'
        let a_idx = app
            .recent_rows()
            .iter()
            .position(|r| matches!(r, RecentRow::Project(p) if p.path == proj_a))
            .unwrap();
        app.recents_selected = a_idx;
        app.session_filter = SessionFilter::ActiveWorkspace;
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));

        assert_eq!(app.tab, Tab::Sessions);
        assert_eq!(app.session_filter, SessionFilter::All);
        assert_eq!(
            app.session_project_scope
                .as_ref()
                .and_then(|s| s.path.as_ref()),
            Some(&proj_a)
        );
        let filtered = app.filtered_sessions();
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].session_id, "sess-a1");

        // Pressing 'p' clears the project scope
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(app.session_project_scope.is_none());
        assert_eq!(app.filtered_sessions().len(), 2);

        // Selecting a session row and pressing 'p' scopes to that session's project; Esc clears without quitting
        let b_row = app
            .session_rows()
            .iter()
            .position(|r| matches!(r, SessionRow::Session(s) if s.session_id == "sess-b1"))
            .unwrap();
        app.sessions_selected = b_row;
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert_eq!(
            app.session_project_scope
                .as_ref()
                .and_then(|s| s.path.as_ref()),
            Some(&proj_b)
        );
        assert_eq!(app.filtered_sessions().len(), 1);

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.session_project_scope.is_none());
        assert!(!app.should_quit);
    }

    #[test]
    fn inline_search_filters_sessions_and_recents_cleanly_without_quitting() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let proj_a = home.join("quantum-core");
        let proj_b = home.join("billing-svc");
        std::fs::create_dir_all(&proj_a).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();

        let store = ProfileStore::with_home(home);
        store.set_active_profile("default", Some(&proj_a)).unwrap();
        store.set_active_profile("work", Some(&proj_b)).unwrap();

        let mut app = App::new(store.clone(), proj_a.clone(), Tab::Workspaces);
        app.recent_group_by = RecentGroupBy::Flat;

        let mut s1 = dummy_session(SessionTool::Claude, "sess-q1");
        s1.custom_title = Some("Fix Auth Timeout".into());
        s1.host_workspace = Some(proj_a.clone());
        s1.workspace_name = store.unique_workspace_name(&proj_a);

        let mut s2 = dummy_session(SessionTool::Codex, "sess-b2");
        s2.first_prompt = Some("Upgrade Stripe SDK".into());
        s2.host_workspace = Some(proj_b.clone());
        s2.workspace_name = store.unique_workspace_name(&proj_b);

        app.apply_snapshot(Vec::new(), vec![s1, s2], None);

        // Search in Tab 3 including 'q' (must type, NOT quit!)
        app.workspace_pane = WorkspacePane::Profiles;
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        assert_eq!(app.workspace_pane, WorkspacePane::Recents);
        assert!(app.recent_search_active);
        for c in ['q', 'u', 'a', 'n', 't'] {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert!(!app.should_quit);
        assert_eq!(app.filtered_recents().len(), 1);
        assert_eq!(app.filtered_recents()[0].path, proj_a);

        // Enter locks filter, Esc clears without quitting
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.recent_search_active);
        assert_eq!(app.recent_search_query, "quant");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.recent_search_query.is_empty());
        assert!(!app.should_quit);
        assert_eq!(app.filtered_recents().len(), 2);

        // Search in Tab 2 across multi-word tokens ('stripe' + 'codex')
        app.switch_tab(Tab::Sessions);
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        assert!(app.session_search_active);
        for c in "stripe codex".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        assert_eq!(app.filtered_sessions().len(), 1);
        assert_eq!(app.filtered_sessions()[0].session_id, "sess-b2");

        // Esc while typing clears query & exits search mode without quitting
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.session_search_active);
        assert!(app.session_search_query.is_empty());
        assert!(!app.should_quit);
        assert_eq!(app.filtered_sessions().len(), 2);
    }

    #[test]
    fn handle_paste_routes_to_search_dir_prompt_and_terminal() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("demo-proj");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store, ws.clone(), Tab::Workspaces);

        // 1. Pasting while Tab 3 inline search is active appends text cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        assert!(app.recent_search_active);
        app.handle_paste("demo-proj\n".into());
        assert_eq!(app.recent_search_query, "demo-proj");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        // 2. Pasting while DirPromptModal is open populates modal input without newlines
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        // Tab 3 doesn't use 'w', switch to Tab 1 ('w' opens DirPromptModal)
        app.switch_tab(Tab::Launch);
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        assert!(app.dir_prompt_modal.is_some());
        if let Some(m) = &mut app.dir_prompt_modal {
            m.input.clear();
        }
        app.handle_paste("~/workspace/new-dir\r\n".into());
        assert_eq!(
            app.dir_prompt_modal.as_ref().unwrap().input,
            "~/workspace/new-dir"
        );
    }

    #[test]
    fn handle_paste_rewrites_in_workspace_file_path_into_terminal() {
        let tmp = TempDir::new().unwrap();
        let root = resolve_path(tmp.path());
        let ws = root.join("my-proj");
        let assets = ws.join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        let shot = assets.join("ui bug.png");
        std::fs::write(&shot, b"png").unwrap();

        let out_file = root.join("captured_paste.bin");
        let store = ProfileStore::with_home(root);
        let mut app = App::new(store, ws.clone(), Tab::Terminal);

        let mut cmd = portable_pty::CommandBuilder::new("sh");
        cmd.arg("-c");
        cmd.arg(format!(
            "stty raw -echo 2>/dev/null || true; printf '\\033[?2004h'; exec cat > '{}'",
            out_file.display()
        ));
        let term = EmbeddedTerminal::spawn_command(
            7,
            "ctr-ws-rewrite".into(),
            "claude:my-proj".into(),
            "~/my-proj".into(),
            "default".into(),
            None,
            cmd,
            24,
            80,
        )
        .unwrap();
        app.terminals.push(term);
        app.running_containers.push(RunningContainer {
            id: "ctr-ws-rewrite".into(),
            name: "ai-claude-my-proj".into(),
            image: "my-claude-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("claude".into()),
            profile: Some("default".into()),
            workspace: Some(ws.display().to_string()),
            workspace_name: Some("my-proj".into()),
            session_id: None,
            ssh_enabled: Some(false),
            extra_mounts: Vec::new(),
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if app.terminals[0].bracketed_paste() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert!(app.terminals[0].bracketed_paste());

        // Drop a quoted host file residing inside workspace -> rewritten synchronously to /workspace/my-proj/...
        app.handle_paste(format!("'{}'", shot.display()));
        assert!(app.active_paste_bridge.is_none());

        let expected = "\x1b[200~'/workspace/my-proj/assets/ui bug.png'\x1b[201~";
        let read_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut got = String::new();
        while std::time::Instant::now() < read_deadline {
            if let Ok(s) = std::fs::read_to_string(&out_file) {
                got = s;
                if got == expected {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(got, expected);
    }

    #[test]
    fn resize_active_terminal_updates_all_open_terminal_tabs() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let mut app = App::new(store, tmp.path().to_path_buf(), Tab::Launch);

        for id in 1..=2 {
            let mut cmd = portable_pty::CommandBuilder::new("cat");
            cmd.arg("-");
            let term = EmbeddedTerminal::spawn_command(
                id,
                format!("ctr-{id}"),
                format!("claude:ws{id}"),
                format!("~/ws{id}"),
                "default".into(),
                None,
                cmd,
                30,
                100,
            )
            .unwrap();
            app.terminals.push(term);
        }
        app.active_terminal_idx = 0;

        // Even while on Tab::Launch, resize updates terminal_viewport and all background tabs
        app.resize_active_terminal(200, 60);
        assert_eq!(app.terminal_viewport, (56, 200));
        for t in &app.terminals {
            let parser = t.parser.lock().unwrap();
            assert_eq!(parser.screen().size(), (56, 200));
        }
    }

    #[test]
    fn apply_hook_states_updates_live_claude_badge_and_options_cycles_sync_mode() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let mut app = App::new(store.clone(), tmp.path().to_path_buf(), Tab::Launch);

        let mut sess = dummy_session(SessionTool::Claude, "sess-hook-1");
        sess.live_container = Some(RunningContainer {
            id: "ctr1234567890".into(),
            name: "ai-claude-app".into(),
            image: "my-claude-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("claude".into()),
            profile: Some("default".into()),
            workspace: Some("/tmp/app".into()),
            workspace_name: Some("app".into()),
            session_id: Some("sess-hook-1".into()),
            ssh_enabled: Some(false),
            extra_mounts: Vec::new(),
        });
        sess.state = SessionState::Idle;
        app.all_sessions = vec![sess];

        let mut hook_map = HashMap::new();
        hook_map.insert(
            "sess-hook-1".to_string(),
            HookStatus {
                session_id: "sess-hook-1".into(),
                status: "waiting_permission".into(),
                event: "PermissionRequest".into(),
                tool_name: Some("Bash".into()),
                notification_type: Some("permission_prompt".into()),
                message: None,
                cwd: Some("/workspace/app".into()),
                hostname: Some("ctr1234567890".into()),
                tmux_session: None,
                profile: Some("default".into()),
                updated_at: Some(chrono::Utc::now()),
            },
        );
        assert!(app.apply_hook_states(vec![(
            SessionTool::Claude,
            "default".to_string(),
            hook_map
        )]));
        assert_eq!(
            app.all_sessions[0].state,
            SessionState::WaitingPermission {
                tool: Some("Bash".into()),
                message: None,
            }
        );
        assert_eq!(app.all_sessions[0].state_source, StateSource::Hook);

        // Also verify Codex hook update transitions live Codex session & queues notification
        app.options.notifications.channel_terminal_osc = true;
        let mut codex_sess = dummy_session(SessionTool::Codex, "codex-hook-1");
        codex_sess.live_container = Some(RunningContainer {
            id: "codexctr1".into(),
            name: "ai-codex-app".into(),
            image: "my-codex-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("codex".into()),
            profile: Some("default".into()),
            workspace: Some("/tmp/app".into()),
            workspace_name: Some("app".into()),
            session_id: Some("codex-hook-1".into()),
            ssh_enabled: Some(false),
            extra_mounts: Vec::new(),
        });
        codex_sess.state = SessionState::Thinking;
        app.apply_snapshot(vec![], vec![codex_sess], None);
        assert!(app.pending_notifications.is_empty());

        let mut codex_map = HashMap::new();
        codex_map.insert(
            "codex-hook-1".to_string(),
            HookStatus {
                session_id: "codex-hook-1".into(),
                status: "waiting_permission".into(),
                event: "PermissionRequest".into(),
                tool_name: Some("Bash".into()),
                notification_type: None,
                message: None,
                cwd: Some("/workspace/app".into()),
                hostname: Some("codexctr1".into()),
                tmux_session: None,
                profile: Some("default".into()),
                updated_at: Some(chrono::Utc::now()),
            },
        );
        assert!(app.apply_hook_states(vec![(
            SessionTool::Codex,
            "default".to_string(),
            codex_map
        )]));
        assert_eq!(
            app.all_sessions[0].state,
            SessionState::WaitingPermission {
                tool: Some("Bash".into()),
                message: None,
            }
        );
        assert_eq!(app.pending_notifications.len(), 1);
        app.pending_notifications.clear();

        // Also verify OpenCode hook update transitions live OpenCode session & queues notification
        let mut oc_sess = dummy_session(SessionTool::OpenCode, "ses_oc_1");
        oc_sess.live_container = Some(RunningContainer {
            id: "occtr1".into(),
            name: "ai-opencode-app".into(),
            image: "my-opencode-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("opencode".into()),
            profile: Some("default".into()),
            workspace: Some("/tmp/app".into()),
            workspace_name: Some("app".into()),
            session_id: Some("ses_oc_1".into()),
            ssh_enabled: Some(false),
            extra_mounts: Vec::new(),
        });
        oc_sess.state = SessionState::Thinking;
        app.apply_snapshot(vec![], vec![oc_sess], None);
        assert!(app.pending_notifications.is_empty());

        let mut oc_map = HashMap::new();
        oc_map.insert(
            "ses_oc_1".to_string(),
            HookStatus {
                session_id: "ses_oc_1".into(),
                status: "waiting_permission".into(),
                event: "PermissionRequest".into(),
                tool_name: Some("Question".into()),
                notification_type: None,
                message: None,
                cwd: Some("/workspace/app".into()),
                hostname: Some("occtr1".into()),
                tmux_session: None,
                profile: Some("default".into()),
                updated_at: Some(chrono::Utc::now()),
            },
        );
        assert!(app.apply_hook_states(vec![(
            SessionTool::OpenCode,
            "default".to_string(),
            oc_map
        )]));
        assert_eq!(
            app.all_sessions[0].state,
            SessionState::WaitingPermission {
                tool: Some("Question".into()),
                message: None,
            }
        );
        assert_eq!(app.pending_notifications.len(), 1);
        app.pending_notifications.clear();

        // Also verify Antigravity hook update transitions live session to Ready & queues notification
        let mut agy_sess = dummy_session(SessionTool::Antigravity, "conv-agy-1");
        agy_sess.live_container = Some(RunningContainer {
            id: "agyctr1".into(),
            name: "ai-agy-app".into(),
            image: "my-antigravity-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("antigravity".into()),
            profile: Some("default".into()),
            workspace: Some("/tmp/app".into()),
            workspace_name: Some("app".into()),
            session_id: Some("conv-agy-1".into()),
            ssh_enabled: Some(false),
            extra_mounts: Vec::new(),
        });
        agy_sess.state = SessionState::RunningTool {
            tool: "run_command".into(),
        };
        app.apply_snapshot(vec![], vec![agy_sess], None);
        assert!(app.pending_notifications.is_empty());

        let mut agy_map = HashMap::new();
        agy_map.insert(
            "conv-agy-1".to_string(),
            HookStatus {
                session_id: "conv-agy-1".into(),
                status: "waiting_input".into(),
                event: "Stop".into(),
                tool_name: None,
                notification_type: None,
                message: None,
                cwd: Some("/workspace/app".into()),
                hostname: Some("agyctr1".into()),
                tmux_session: None,
                profile: Some("default".into()),
                updated_at: Some(chrono::Utc::now()),
            },
        );
        assert!(app.apply_hook_states(vec![(
            SessionTool::Antigravity,
            "default".to_string(),
            agy_map
        )]));
        assert_eq!(app.all_sessions[0].state, SessionState::WaitingForInput);
        assert_eq!(app.pending_notifications.len(), 1);
        app.pending_notifications.clear();

        // Open options modal and verify Row 5 cycles TerminalRefreshMode and persists
        assert_eq!(
            app.options.terminal_refresh_mode,
            TerminalRefreshMode::Balanced
        );
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
        assert!(app.options_modal.is_some());
        for _ in 0..5 {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        assert_eq!(app.options_modal.as_ref().unwrap().selected, 5);
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(
            app.options.terminal_refresh_mode,
            TerminalRefreshMode::LowCpu
        );
        assert_eq!(
            store.load_options().terminal_refresh_mode,
            TerminalRefreshMode::LowCpu
        );
    }

    #[test]
    fn notification_modal_toggles_channels_edits_ntfy_and_queues_test_alert() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let mut app = App::new(store.clone(), tmp.path().to_path_buf(), Tab::Launch);

        // Open Options ('o') -> press 'n' -> opens NotificationSettingsModal cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
        assert!(app.options_modal.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(app.notification_modal.is_some());

        // Enable multiple channels simultaneously: Row 0 (OS Desktop) + Row 1 (OSC) + Row 3 (ntfy)
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));

        let saved = store.load_options();
        assert!(saved.notifications.channel_os_desktop);
        assert!(saved.notifications.channel_terminal_osc);
        assert!(!saved.notifications.channel_terminal_bell);
        assert!(saved.notifications.channel_ntfy);

        // Step to Row 9 (ntfy Topic), edit inline & save via Enter
        while app.notification_modal.as_ref().unwrap().selected != 9 {
            app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        for ch in "ai-alerts-test".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            store.load_options().notifications.ntfy_topic,
            "ai-alerts-test"
        );

        // Trigger Send Test Notification via 't' -> queues test payload
        assert!(app.pending_notifications.is_empty());
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        assert_eq!(app.pending_notifications.len(), 1);
        assert!(app.pending_notifications[0].is_test);

        // Esc closes NotificationSettingsModal back into OptionsModal
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.notification_modal.is_none());
        assert!(app.options_modal.is_some());
    }

    #[test]
    fn help_modal_opens_scrolls_and_closes_on_manager_tabs_and_respects_search() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let mut app = App::new(store, tmp.path().to_path_buf(), Tab::Launch);

        // '?' opens Help focused on Tab::Launch
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        let modal = app.help_modal.as_ref().expect("help modal should open");
        assert_eq!(modal.focused_tab, Tab::Launch);
        assert_eq!(modal.scroll, 0);
        assert!(app.has_modal_open());

        // Scroll down/up/page/end/home + mouse wheel
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(app.help_modal.as_ref().unwrap().scroll, 1);
        app.handle_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
        assert_eq!(app.help_modal.as_ref().unwrap().scroll, 11);
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(app.help_modal.as_ref().unwrap().scroll, 10);
        app.handle_mouse(
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 10,
                row: 10,
                modifiers: KeyModifiers::NONE,
            },
            100,
            24,
        );
        assert_eq!(app.help_modal.as_ref().unwrap().scroll, 13);
        app.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        let end_scroll = app.help_modal.as_ref().unwrap().scroll;
        assert!(end_scroll > 0);
        app.handle_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(app.help_modal.as_ref().unwrap().scroll, end_scroll - 1);
        app.handle_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        assert_eq!(app.help_modal.as_ref().unwrap().scroll, 0);

        // '?' closes Help cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(app.help_modal.is_none());

        // Switch to Tab 2 (Sessions) and verify F1 opens Help focused on Sessions
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
        assert_eq!(app.help_modal.as_ref().unwrap().focused_tab, Tab::Sessions);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.help_modal.is_none());

        // While '/' search is active on Tab 2, '?' types into search instead of opening Help
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        assert!(app.session_search_active);
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(app.help_modal.is_none());
        assert_eq!(app.session_search_query, "?");
    }

    #[test]
    fn help_modal_tab4_f1_and_switcher_question_mark_leave_bare_question_mark_for_pty() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let mut app = App::new(store, tmp.path().to_path_buf(), Tab::Terminal);

        let mut cmd = portable_pty::CommandBuilder::new("cat");
        cmd.arg("-");
        let term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-help-test".into(),
            "claude:repo".into(),
            "~/repo".into(),
            "default".into(),
            None,
            cmd,
            24,
            80,
        )
        .unwrap();
        app.terminals.push(term);

        // Bare '?' on active Tab 4 passes to PTY and does NOT open Help
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(app.help_modal.is_none());
        assert_eq!(app.tab, Tab::Terminal);

        // F1 directly opens Help focused on Tab::Terminal
        app.handle_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
        assert_eq!(app.help_modal.as_ref().unwrap().focused_tab, Tab::Terminal);
        // Pressing F1 again closes Help and stays on Tab::Terminal
        app.handle_key(KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE));
        assert!(app.help_modal.is_none());
        assert_eq!(app.tab, Tab::Terminal);

        // F8 -> '?' opens Help focused on Tab::Terminal and closes switcher
        app.handle_key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_none());
        assert_eq!(app.help_modal.as_ref().unwrap().focused_tab, Tab::Terminal);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.help_modal.is_none());
        assert_eq!(app.tab, Tab::Terminal);
    }

    #[test]
    fn mounts_modal_workspace_mode_adds_toggles_removes_and_locks_primary() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("app");
        let shared = home.join("shared-lib");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&shared).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store.clone(), ws.clone(), Tab::Launch);

        // Press 'm' on Tab 1 to open Mounts modal
        app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(app.mounts_modal.is_some());

        // Move to Row 0 (primary workspace) and verify remove / ro toggle are blocked
        app.mounts_modal.as_mut().unwrap().selected = 0;
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert!(app
            .mounts_modal
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap_or("")
            .contains("cannot be unmounted"));
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        assert!(app
            .mounts_modal
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap_or("")
            .contains("locked"));

        // Press 'a' -> opens DirPromptModal(AddExtraMount), submit `shared`
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert!(matches!(
            app.dir_prompt_modal.as_ref().map(|m| &m.purpose),
            Some(DirPromptPurpose::AddExtraMount)
        ));
        app.dir_prompt_modal.as_mut().unwrap().input = shared.to_string_lossy().into_owned();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.dir_prompt_modal.is_none());
        assert!(app.mounts_modal.is_some());
        assert_eq!(app.mounts_modal.as_ref().unwrap().mounts.len(), 1);
        assert_eq!(store.get_project_extra_mounts(&ws).len(), 1);
        assert!(!store.get_project_extra_mounts(&ws)[0].read_only);

        // Toggle selected extra mount to read-only ('r')
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        assert!(store.get_project_extra_mounts(&ws)[0].read_only);

        // Trying to add primary workspace as an extra mount is rejected cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        app.dir_prompt_modal.as_mut().unwrap().input = ws.to_string_lossy().into_owned();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app
            .mounts_modal
            .as_ref()
            .unwrap()
            .error
            .as_deref()
            .unwrap_or("")
            .contains("Primary workspace"));
        assert_eq!(store.get_project_extra_mounts(&ws).len(), 1);

        // Remove the extra mount ('d') -> persisted immediately
        app.mounts_modal.as_mut().unwrap().selected = 1;
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert!(app.mounts_modal.as_ref().unwrap().mounts.is_empty());
        assert!(store.get_project_extra_mounts(&ws).is_empty());

        // Esc closes cleanly
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.mounts_modal.is_none());
    }

    #[test]
    fn mounts_modal_live_container_stages_edits_opens_confirm_and_cancels_cleanly() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("demo");
        let extra = home.join("docs");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&extra).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store.clone(), ws.clone(), Tab::Terminal);

        let mut cmd = portable_pty::CommandBuilder::new("cat");
        cmd.arg("-");
        let term = EmbeddedTerminal::spawn_command(
            1,
            "ctr-mounts-1".into(),
            "claude:demo".into(),
            "~/demo".into(),
            "default".into(),
            None,
            cmd,
            24,
            80,
        )
        .unwrap();
        app.terminals.push(term);

        let ctr = RunningContainer {
            id: "ctr-mounts-1".into(),
            name: "ai-claude-demo".into(),
            image: "my-claude-image:latest".into(),
            status: "Up 2m".into(),
            tool: Some("claude-auto".into()),
            profile: Some("default".into()),
            workspace: Some(ws.display().to_string()),
            workspace_name: Some("demo".into()),
            session_id: Some("sess-mnt-77".into()),
            ssh_enabled: Some(true),
            extra_mounts: Vec::new(),
        };
        let mut sess = dummy_session(SessionTool::Claude, "sess-mnt-77");
        sess.host_workspace = Some(ws.clone());
        sess.host_workspace_exists = true;
        sess.live_container = Some(ctr.clone());
        app.apply_snapshot(vec![ctr], vec![sess], None);

        // F8 -> 'm' opens LiveContainer MountsModal
        app.handle_key(KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        assert!(app.terminal_switcher_modal.is_none());
        assert!(app.mounts_modal.as_ref().unwrap().is_live());
        assert!(!app.mounts_modal.as_ref().unwrap().has_changes());

        // Stage adding `extra` and toggling to ro -> NOT persisted yet!
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        app.dir_prompt_modal.as_mut().unwrap().input = extra.to_string_lossy().into_owned();
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        assert!(app.mounts_modal.as_ref().unwrap().has_changes());
        assert!(store.get_project_extra_mounts(&ws).is_empty());

        // Press 's' -> opens RestartMountsConfirm with exact preserved session ID and staged mount
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        assert!(app.mounts_modal.is_none());
        match &app.lifecycle_modal {
            Some(LifecycleModal::RestartMountsConfirm {
                terminal_idx,
                entry,
                next_mounts,
                ..
            }) => {
                assert_eq!(*terminal_idx, Some(0));
                assert_eq!(entry.session_id.as_deref(), Some("sess-mnt-77"));
                assert_eq!(entry.tool_id, "claude-auto");
                assert!(entry.ssh_agent_enabled);
                assert_eq!(next_mounts.len(), 1);
                assert_eq!(next_mounts[0].host_path, extra);
                assert!(next_mounts[0].read_only);
            }
            _ => panic!("expected RestartMountsConfirm modal"),
        }

        // Pressing Esc on confirm returns back to MountsModal with staged edits intact
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.lifecycle_modal.is_none());
        assert!(app.mounts_modal.as_ref().unwrap().has_changes());

        // Pressing Esc on MountsModal discards staged edits cleanly without saving
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.mounts_modal.is_none());
        assert!(store.get_project_extra_mounts(&ws).is_empty());
        assert_eq!(app.terminals.len(), 1);
    }

    #[test]
    fn active_tab_clipboard_routing_ignores_background_tabs_and_expires_flash() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let ws = tmp.path().join("demo");
        std::fs::create_dir_all(&ws).unwrap();
        let mut app = App::new(store, ws, Tab::Terminal);

        // Tab 0 (active) emits OSC 52 "from-active"
        let mut cmd0 = portable_pty::CommandBuilder::new("sh");
        cmd0.arg("-c");
        cmd0.arg("printf '\\033]52;c;ZnJvbS1hY3RpdmU=\\007READY0\\r\\n'; exec cat");
        let t0 = EmbeddedTerminal::spawn_command(
            1,
            "ctr-clip-0".into(),
            "claude:t0".into(),
            "~/demo".into(),
            "default".into(),
            None,
            cmd0,
            24,
            80,
        )
        .unwrap();

        // Tab 1 (background) emits OSC 52 "from-bg"
        let mut cmd1 = portable_pty::CommandBuilder::new("sh");
        cmd1.arg("-c");
        cmd1.arg("printf '\\033]52;c;ZnJvbS1iZw==\\007READY1\\r\\n'; exec cat");
        let t1 = EmbeddedTerminal::spawn_command(
            2,
            "ctr-clip-1".into(),
            "claude:t1".into(),
            "~/demo".into(),
            "default".into(),
            None,
            cmd1,
            24,
            80,
        )
        .unwrap();

        app.terminals.push(t0);
        app.terminals.push(t1);
        app.active_terminal_idx = 0;

        // Wait until both children have emitted their READY markers into vt100
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let r0 = app.terminals[0]
                .parser
                .lock()
                .unwrap()
                .screen()
                .contents()
                .contains("READY0");
            let r1 = app.terminals[1]
                .parser
                .lock()
                .unwrap()
                .screen()
                .contents()
                .contains("READY1");
            if r0 && r1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        // Only Tab 0's payload is queued; Tab 1's background OSC 52 is drained & dropped
        assert!(app.drain_terminal_clipboard_events());
        assert_eq!(app.pending_clipboard_copies, vec!["from-active"]);
        assert!(app.terminals[1].drain_clipboard_copies().is_empty());

        // Switching to Tab 1 (Manager) causes active terminal OSC 52 / selection to be ignored
        app.pending_clipboard_copies.clear();
        app.tab = Tab::Launch;
        // Trigger a native selection on Tab 0 directly, then drain while on Tab::Launch
        app.terminals[0].handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column: 0,
                row: TAB4_TOP_BAR_HEIGHT,
                modifiers: KeyModifiers::NONE,
            },
            0,
            TAB4_TOP_BAR_HEIGHT,
            80,
            24,
        );
        app.terminals[0].handle_mouse(
            MouseEvent {
                kind: MouseEventKind::Up(crossterm::event::MouseButton::Left),
                column: 5,
                row: TAB4_TOP_BAR_HEIGHT,
                modifiers: KeyModifiers::NONE,
            },
            0,
            TAB4_TOP_BAR_HEIGHT,
            80,
            24,
        );
        assert!(!app.drain_terminal_clipboard_events());
        assert!(app.pending_clipboard_copies.is_empty());

        // Copy flash badge sets cleanly and expires once past expires_at
        app.apply_clipboard_feedback(ClipboardCopyFeedback {
            char_count: 11,
            line_count: 1,
            error: None,
            osc52_passthrough: None,
        });
        assert_eq!(
            app.copy_flash.as_ref().map(|f| f.label.as_str()),
            Some(" [COPIED 11c] ")
        );
        assert!(!app.expire_copy_flash());
        app.copy_flash.as_mut().unwrap().expires_at =
            Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        assert!(app.expire_copy_flash());
        assert!(app.copy_flash.is_none());
    }

    #[test]
    fn dir_browser_ctrl_n_creates_folder_and_returns_to_dir_prompt_modal() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let initial_ws = home.join("projects");
        std::fs::create_dir_all(&initial_ws).unwrap();

        let store = ProfileStore::with_home(home.clone());
        let mut app = App::new(store, initial_ws.clone(), Tab::Launch);

        // Press 'w' -> open workspace folder prompt, then Ctrl+B -> open visual directory browser
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));
        assert!(
            app.dir_prompt_modal
                .as_ref()
                .unwrap()
                .dir_picker
                .as_ref()
                .unwrap()
                .allow_create
        );

        // Press Ctrl+N -> enter inline New Folder draft mode
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
        assert!(app
            .dir_prompt_modal
            .as_ref()
            .unwrap()
            .dir_picker
            .as_ref()
            .unwrap()
            .new_dir
            .is_some());

        // Type name + paste suffix, verify Esc cancels draft without closing browser
        for ch in "temp-".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_paste("draft\n".to_string());
        assert_eq!(
            app.dir_prompt_modal
                .as_ref()
                .unwrap()
                .dir_picker
                .as_ref()
                .unwrap()
                .new_dir
                .as_ref()
                .unwrap()
                .input,
            "temp-draft"
        );
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app
            .dir_prompt_modal
            .as_ref()
            .unwrap()
            .dir_picker
            .as_ref()
            .unwrap()
            .new_dir
            .is_none());

        // Type non-matching filter -> auto-focuses NewFolder -> Enter opens pre-filled draft
        for ch in "fresh-app".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            app.dir_prompt_modal
                .as_ref()
                .unwrap()
                .dir_picker
                .as_ref()
                .unwrap()
                .new_dir
                .as_ref()
                .unwrap()
                .input,
            "fresh-app"
        );

        // Submit draft -> creates ~/projects/fresh-app on disk, closes DirPicker, returns to prompt
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let expected = resolve_path(&initial_ws.join("fresh-app"));
        assert!(expected.is_dir());
        let modal = app
            .dir_prompt_modal
            .as_ref()
            .expect("prompt should remain open");
        assert!(modal.dir_picker.is_none());
        assert_eq!(modal.input, "~/projects/fresh-app");
        assert_eq!(
            modal.hint.as_deref(),
            Some("Folder created — press Enter to open workspace.")
        );

        // Single final Enter activates the new workspace immediately
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.dir_prompt_modal.is_none());
        assert_eq!(app.active_workspace, expected);
    }

    #[test]
    fn dir_browser_disables_new_folder_for_select_repo_dir() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws = home.join("work");
        std::fs::create_dir_all(&ws).unwrap();

        let store = ProfileStore::with_home(home);
        let mut app = App::new(store, ws, Tab::Launch);

        // Open Build modal ('b') -> Change repo dir ('d') -> Browse ('Ctrl+B')
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL));

        let picker = app
            .dir_prompt_modal
            .as_ref()
            .unwrap()
            .dir_picker
            .as_ref()
            .expect("DirPicker should be open");
        assert!(!picker.allow_create);
        assert!(!picker
            .visible_entries()
            .iter()
            .any(|e| matches!(e, dir_picker::DirPickerEntry::NewFolder)));

        // Ctrl+N is a no-op for SelectRepoDir
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
        assert!(app
            .dir_prompt_modal
            .as_ref()
            .unwrap()
            .dir_picker
            .as_ref()
            .unwrap()
            .new_dir
            .is_none());
    }
}
