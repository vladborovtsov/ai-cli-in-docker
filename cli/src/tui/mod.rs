pub mod views;

use crate::config::{resolve_path, ProfileStore, RecentProject};
use crate::docker::{
    attach_container_tmux, check_image_statuses, launch_tool, list_running_containers,
    stop_container, ImageStatuses, LaunchOptions, RunningContainer, Tool,
};
use crate::hooks::{hooks_installed, install_hooks, uninstall_hooks};
use crate::sessions::{scan_all_sessions, AiSession, SessionTool, StateSource};
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const REFRESH_INTERVAL: Duration = Duration::from_millis(1500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Launch,
    Sessions,
    Workspaces,
}

impl Tab {
    pub fn index(self) -> usize {
        match self {
            Self::Launch => 0,
            Self::Sessions => 1,
            Self::Workspaces => 2,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Launch => Self::Sessions,
            Self::Sessions => Self::Workspaces,
            Self::Workspaces => Self::Launch,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Launch => Self::Workspaces,
            Self::Sessions => Self::Launch,
            Self::Workspaces => Self::Sessions,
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

#[derive(Debug, Clone)]
pub enum LaunchAction {
    Launch(Tool),
    ToggleSsh,
    ToggleHooks,
    OpenSessions,
}

#[derive(Debug, Clone)]
pub struct LaunchItem {
    pub label: String,
    pub action: LaunchAction,
}

enum ForegroundCommand {
    Launch(LaunchOptions),
    Attach {
        container_id: String,
        tmux_session: Option<String>,
    },
}

pub struct App {
    pub store: ProfileStore,
    pub active_workspace: PathBuf,
    pub active_profile: String,
    pub tab: Tab,

    pub launch_selected: usize,
    pub sessions_selected: usize,
    pub recents_selected: usize,
    pub profiles_selected: usize,
    pub workspace_pane: WorkspacePane,
    pub session_filter: SessionFilter,
    pub tool_filter: Option<SessionTool>,

    pub running_containers: Vec<RunningContainer>,
    pub all_sessions: Vec<AiSession>,
    pub image_statuses: ImageStatuses,
    pub recents: Vec<RecentProject>,
    pub profiles: Vec<String>,
    pub ssh_enabled: bool,
    pub active_profile_hooks_installed: bool,

    pub status_message: Option<String>,
    pub creating_profile_input: Option<String>,
    pub last_refresh: Instant,
    pub should_quit: bool,
}

impl App {
    pub fn new(store: ProfileStore, workspace: PathBuf, initial_tab: Tab) -> Self {
        let resolved_ws = resolve_path(&workspace);
        let active_profile = store.resolve_active_profile(&resolved_ws);
        let mut app = Self {
            store,
            active_workspace: resolved_ws,
            active_profile,
            tab: initial_tab,
            launch_selected: 0,
            sessions_selected: 0,
            recents_selected: 0,
            profiles_selected: 0,
            workspace_pane: WorkspacePane::Recents,
            session_filter: SessionFilter::All,
            tool_filter: None,
            running_containers: Vec::new(),
            all_sessions: Vec::new(),
            image_statuses: ImageStatuses::default(),
            recents: Vec::new(),
            profiles: Vec::new(),
            ssh_enabled: false,
            active_profile_hooks_installed: false,
            status_message: None,
            creating_profile_input: None,
            last_refresh: Instant::now() - REFRESH_INTERVAL,
            should_quit: false,
        };
        app.refresh_all(true);
        app
    }

    pub fn refresh_all(&mut self, include_images: bool) {
        self.running_containers = list_running_containers();
        self.all_sessions = scan_all_sessions(&self.store, None, None, &self.running_containers);
        if include_images {
            self.image_statuses = check_image_statuses();
        }
        self.profiles = self.store.list_profiles();
        self.recents = self.store.list_recents(&self.active_profile);
        self.ssh_enabled = self.store.should_mount_ssh_agent(&self.active_workspace);
        let claude_dir = self.store.profile_paths(&self.active_profile).claude_config;
        self.active_profile_hooks_installed = hooks_installed(&claude_dir);
        self.clamp_selections();
        self.last_refresh = Instant::now();
    }

    pub fn filtered_sessions(&self) -> Vec<&AiSession> {
        let active_ws_name = self.store.unique_workspace_name(&self.active_workspace);
        self.all_sessions
            .iter()
            .filter(|s| {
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
            .collect()
    }

    pub fn launch_items(&self) -> Vec<LaunchItem> {
        let mut items = Vec::new();
        if let Some(last_id) = self.store.get_project_last_tool(&self.active_workspace) {
            if let Some(tool) = Tool::from_id(&last_id) {
                items.push(LaunchItem {
                    label: format!("Launch Last Used ({})", tool.display_name()),
                    action: LaunchAction::Launch(tool),
                });
            }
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
            label: format!(
                "Project SSH Agent: [ {} ]",
                if self.ssh_enabled {
                    "Enabled"
                } else {
                    "Disabled"
                }
            ),
            action: LaunchAction::ToggleSsh,
        });
        items.push(LaunchItem {
            label: format!(
                "Claude Tracking Hooks ({}): [ {} ]",
                self.active_profile,
                if self.active_profile_hooks_installed {
                    "Installed"
                } else {
                    "Not Installed"
                }
            ),
            action: LaunchAction::ToggleHooks,
        });
        items.push(LaunchItem {
            label: format!(
                "Inspect Tracked AI Sessions ({} total, {} live)",
                self.all_sessions.len(),
                self.all_sessions.iter().filter(|s| s.is_live()).count()
            ),
            action: LaunchAction::OpenSessions,
        });
        items
    }

    fn clamp_selections(&mut self) {
        let launch_len = self.launch_items().len();
        if launch_len > 0 && self.launch_selected >= launch_len {
            self.launch_selected = launch_len - 1;
        }
        let sess_len = self.filtered_sessions().len();
        if sess_len == 0 {
            self.sessions_selected = 0;
        } else if self.sessions_selected >= sess_len {
            self.sessions_selected = sess_len - 1;
        }
        if !self.recents.is_empty() && self.recents_selected >= self.recents.len() {
            self.recents_selected = self.recents.len() - 1;
        }
        if !self.profiles.is_empty() && self.profiles_selected >= self.profiles.len() {
            self.profiles_selected = self.profiles.len() - 1;
        }
    }

    fn toggle_hooks_for_profile(&mut self, profile: &str) {
        let claude_dir = self.store.profile_paths(profile).claude_config;
        if hooks_installed(&claude_dir) {
            match uninstall_hooks(&claude_dir) {
                Ok(()) => {
                    self.status_message =
                        Some(format!("Uninstalled Claude tracking hooks for '{profile}'."));
                }
                Err(e) => {
                    self.status_message = Some(format!("Failed to uninstall hooks: {e}"));
                }
            }
        } else {
            match install_hooks(&claude_dir) {
                Ok(()) => {
                    self.status_message = Some(format!(
                        "Installed Claude tracking hooks for '{profile}' (settings.json updated)."
                    ));
                }
                Err(e) => {
                    self.status_message = Some(format!("Failed to install hooks: {e}"));
                }
            }
        }
        self.refresh_all(false);
    }

    fn handle_key(&mut self, key: KeyEvent) -> Option<ForegroundCommand> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.should_quit = true;
            return None;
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
                                self.refresh_all(false);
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

        // Global navigation keys
        match key.code {
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                self.should_quit = true;
                return None;
            }
            KeyCode::Char('1') => {
                self.tab = Tab::Launch;
                return None;
            }
            KeyCode::Char('2') => {
                self.tab = Tab::Sessions;
                return None;
            }
            KeyCode::Char('3') => {
                self.tab = Tab::Workspaces;
                return None;
            }
            KeyCode::Tab => {
                self.tab = self.tab.next();
                return None;
            }
            KeyCode::BackTab => {
                self.tab = self.tab.prev();
                return None;
            }
            KeyCode::Char('r') => {
                self.refresh_all(true);
                self.status_message = Some("Refreshed containers, images, and AI sessions.".into());
                return None;
            }
            _ => {}
        }

        match self.tab {
            Tab::Launch => self.handle_launch_key(key),
            Tab::Sessions => self.handle_sessions_key(key),
            Tab::Workspaces => self.handle_workspaces_key(key),
        }
    }

    fn handle_launch_key(&mut self, key: KeyEvent) -> Option<ForegroundCommand> {
        let items = self.launch_items();
        let len = items.len();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if len > 0 {
                    self.launch_selected = if self.launch_selected == 0 {
                        len - 1
                    } else {
                        self.launch_selected - 1
                    };
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if len > 0 {
                    self.launch_selected = (self.launch_selected + 1) % len;
                }
            }
            KeyCode::Char('s') => {
                let next = !self.ssh_enabled;
                if let Err(e) = self.store.set_project_ssh_agent(&self.active_workspace, next) {
                    self.status_message = Some(format!("Failed to update SSH setting: {e}"));
                } else {
                    self.ssh_enabled = next;
                    self.status_message = Some(format!(
                        "Project SSH Agent {}",
                        if next { "enabled" } else { "disabled" }
                    ));
                }
            }
            KeyCode::Char('h') => {
                let prof = self.active_profile.clone();
                self.toggle_hooks_for_profile(&prof);
            }
            KeyCode::Enter => {
                if let Some(item) = items.get(self.launch_selected) {
                    match &item.action {
                        LaunchAction::Launch(tool) => {
                            return Some(ForegroundCommand::Launch(LaunchOptions {
                                tool: *tool,
                                workspace: self.active_workspace.clone(),
                                profile: self.active_profile.clone(),
                                resume_session_id: None,
                                ssh_agent_enabled: self.ssh_enabled,
                            }));
                        }
                        LaunchAction::ToggleSsh => {
                            let next = !self.ssh_enabled;
                            let _ = self
                                .store
                                .set_project_ssh_agent(&self.active_workspace, next);
                            self.ssh_enabled = next;
                            self.status_message = Some(format!(
                                "Project SSH Agent {}",
                                if next { "enabled" } else { "disabled" }
                            ));
                        }
                        LaunchAction::ToggleHooks => {
                            let prof = self.active_profile.clone();
                            self.toggle_hooks_for_profile(&prof);
                        }
                        LaunchAction::OpenSessions => {
                            self.tab = Tab::Sessions;
                        }
                    }
                }
            }
            _ => {}
        }
        None
    }

    fn handle_sessions_key(&mut self, key: KeyEvent) -> Option<ForegroundCommand> {
        let len = self.filtered_sessions().len();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if len > 0 {
                    self.sessions_selected = if self.sessions_selected == 0 {
                        len - 1
                    } else {
                        self.sessions_selected - 1
                    };
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if len > 0 {
                    self.sessions_selected = (self.sessions_selected + 1) % len;
                }
            }
            KeyCode::Char('f') => {
                self.session_filter = self.session_filter.next();
                self.sessions_selected = 0;
                self.status_message =
                    Some(format!("Filter: {}", self.session_filter.label()));
            }
            KeyCode::Char('t') => {
                self.tool_filter = SessionTool::cycle_filter(self.tool_filter);
                self.sessions_selected = 0;
                self.status_message = Some(format!(
                    "Tool filter: {}",
                    SessionTool::filter_label(self.tool_filter)
                ));
            }
            KeyCode::Char('h') => {
                let target_profile = self
                    .filtered_sessions()
                    .get(self.sessions_selected)
                    .map(|s| s.profile.clone())
                    .unwrap_or_else(|| self.active_profile.clone());
                self.toggle_hooks_for_profile(&target_profile);
            }
            KeyCode::Char('a') => {
                let selected = self
                    .filtered_sessions()
                    .get(self.sessions_selected)
                    .cloned()
                    .cloned();
                if let Some(sess) = selected {
                    if let Some(container) = sess.live_container {
                        return Some(ForegroundCommand::Attach {
                            container_id: container.id,
                            tmux_session: None,
                        });
                    } else {
                        self.status_message = Some(
                            "Session has no running container. Press Enter to resume it in Docker."
                                .into(),
                        );
                    }
                }
            }
            KeyCode::Char('x') => {
                let selected = self
                    .filtered_sessions()
                    .get(self.sessions_selected)
                    .cloned()
                    .cloned();
                if let Some(sess) = selected {
                    if let Some(container) = sess.live_container {
                        match stop_container(&container.id) {
                            Ok(()) => {
                                self.status_message =
                                    Some(format!("Stopped container {}", container.id));
                                self.refresh_all(false);
                            }
                            Err(e) => {
                                self.status_message = Some(format!("Failed to stop: {e}"));
                            }
                        }
                    } else {
                        self.status_message = Some("Selected session is not running.".into());
                    }
                }
            }
            KeyCode::Enter | KeyCode::Char('A') | KeyCode::Char('D') => {
                let selected = self
                    .filtered_sessions()
                    .get(self.sessions_selected)
                    .cloned()
                    .cloned();
                if let Some(sess) = selected {
                    // For a synthesized live container without a recorded session ID, attach directly.
                    if sess.state_source == StateSource::Container && key.code == KeyCode::Enter {
                        if let Some(container) = sess.live_container {
                            return Some(ForegroundCommand::Attach {
                                container_id: container.id,
                                tmux_session: None,
                            });
                        }
                    }

                    let tool = match key.code {
                        KeyCode::Char('A') => {
                            if sess.tool != SessionTool::Claude {
                                self.status_message = Some(format!(
                                    "Auto Mode ('A') is Claude-only. Press Enter to resume this {} session.",
                                    sess.tool.display_name()
                                ));
                                return None;
                            }
                            Tool::ClaudeAuto
                        }
                        KeyCode::Char('D') => {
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

                    let ws = sess
                        .host_workspace
                        .clone()
                        .unwrap_or_else(|| self.active_workspace.clone());
                    if !ws.is_dir() {
                        self.status_message = Some(format!(
                            "Cannot resume: host workspace '{}' not found on disk.",
                            ws.display()
                        ));
                        return None;
                    }
                    let ssh_enabled = self.store.should_mount_ssh_agent(&ws);
                    let resume_id = if sess.state_source == StateSource::Container {
                        None
                    } else {
                        Some(sess.session_id)
                    };
                    return Some(ForegroundCommand::Launch(LaunchOptions {
                        tool,
                        workspace: ws,
                        profile: sess.profile,
                        resume_session_id: resume_id,
                        ssh_agent_enabled: ssh_enabled,
                    }));
                }
            }
            _ => {}
        }
        None
    }

    fn handle_workspaces_key(&mut self, key: KeyEvent) -> Option<ForegroundCommand> {
        match key.code {
            KeyCode::Left | KeyCode::Char('h') => {
                self.workspace_pane = WorkspacePane::Recents;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                self.workspace_pane = WorkspacePane::Profiles;
            }
            KeyCode::Char(' ') => {
                self.workspace_pane = match self.workspace_pane {
                    WorkspacePane::Recents => WorkspacePane::Profiles,
                    WorkspacePane::Profiles => WorkspacePane::Recents,
                };
            }
            KeyCode::Up | KeyCode::Char('k') => match self.workspace_pane {
                WorkspacePane::Recents => {
                    if !self.recents.is_empty() {
                        self.recents_selected = if self.recents_selected == 0 {
                            self.recents.len() - 1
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
            KeyCode::Down | KeyCode::Char('j') => match self.workspace_pane {
                WorkspacePane::Recents => {
                    if !self.recents.is_empty() {
                        self.recents_selected = (self.recents_selected + 1) % self.recents.len();
                    }
                }
                WorkspacePane::Profiles => {
                    if !self.profiles.is_empty() {
                        self.profiles_selected = (self.profiles_selected + 1) % self.profiles.len();
                    }
                }
            },
            KeyCode::Char('n') => {
                self.creating_profile_input = Some(String::new());
            }
            KeyCode::Enter => match self.workspace_pane {
                WorkspacePane::Recents => {
                    if let Some(proj) = self.recents.get(self.recents_selected).cloned() {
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
                        self.refresh_all(false);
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
                                self.refresh_all(false);
                            }
                            Err(e) => {
                                self.status_message = Some(format!("Error: {e}"));
                            }
                        }
                    }
                }
            },
            _ => {}
        }
        None
    }
}

pub fn run_tui(store: ProfileStore, workspace: PathBuf, initial_tab: Tab) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut app = App::new(store, workspace, initial_tab);
    let result = run_loop(&mut terminal, &mut app);

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> Result<()> {
    while !app.should_quit {
        if app.last_refresh.elapsed() >= REFRESH_INTERVAL {
            app.refresh_all(false);
        }

        terminal.draw(|frame| views::render(frame, app))?;

        if event::poll(Duration::from_millis(200))? {
            if let Event::Key(key) = event::read()? {
                if let Some(cmd) = app.handle_key(key) {
                    // Cleanly leave TUI so Docker owns the interactive TTY
                    disable_raw_mode()?;
                    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
                    terminal.show_cursor()?;

                    let exec_res = match cmd {
                        ForegroundCommand::Launch(opts) => {
                            launch_tool(&app.store, &opts, false).map(|_| ())
                        }
                        ForegroundCommand::Attach {
                            container_id,
                            tmux_session,
                        } => attach_container_tmux(&container_id, tmux_session.as_deref())
                            .map(|_| ()),
                    };

                    // Restore TUI
                    enable_raw_mode()?;
                    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
                    terminal.clear()?;

                    if let Err(e) = exec_res {
                        app.status_message = Some(format!("Docker command failed: {e}"));
                    } else {
                        app.status_message = Some("Returned from container session.".into());
                    }
                    app.refresh_all(true);
                }
            }
        }
    }
    Ok(())
}
