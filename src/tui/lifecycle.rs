use crate::config::{resolve_path, ProfileStore, SessionStartMode, SuspendedSession};
use crate::docker::{
    docker_available, launch_tool_detached, stop_container, ContainerExtraMount, LaunchOptions,
    RunningContainer, Tool,
};
use crate::sessions::{AiSession, SessionTool, StateSource};
use crate::tui::terminal::EmbeddedTerminal;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::thread;

#[derive(Debug, Clone)]
pub struct SuspendTarget {
    pub container_id: String,
    pub label: String,
}

#[derive(Debug, Clone)]
pub enum SuspendEvent {
    Progress {
        completed: usize,
        current_label: String,
    },
    Done {
        errors: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub enum RestoreEvent {
    DockerUnavailable,
    EntryDone {
        completed: usize,
        session: Box<SuspendedSession>,
        container_id: Result<String, String>,
    },
    Finished,
}

#[derive(Debug, Clone)]
pub enum RestartSshEvent {
    Step(String),
    Done {
        entry: Box<SuspendedSession>,
        result: Result<String, String>,
    },
}

pub fn container_id_matches(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a == b || a.starts_with(b) || b.starts_with(a))
}

/// Captures launch parameters, resolved session IDs, and Tab 4 attachment state
/// for all currently running tracked AI containers so they can be stopped and later restored.
pub fn collect_suspended_sessions(
    store: &ProfileStore,
    containers: &[RunningContainer],
    sessions: &[AiSession],
    terminals: &[EmbeddedTerminal],
    active_terminal_idx: usize,
) -> Vec<SuspendedSession> {
    let known_workspaces = store.known_workspace_map();
    let active_term_cid = terminals
        .get(active_terminal_idx)
        .filter(|t| !t.is_exited())
        .map(|t| t.container_id.as_str());

    let mut entries: Vec<(usize, SuspendedSession)> = Vec::new();

    for c in containers {
        let Some(tool) = c
            .tool
            .as_deref()
            .and_then(Tool::from_id)
            .or_else(|| SessionTool::from_container(c).map(SessionTool::default_launch_tool))
        else {
            continue;
        };

        let matched_sess = sessions.iter().find(|s| {
            s.live_container
                .as_ref()
                .is_some_and(|lc| container_id_matches(&lc.id, &c.id))
                || c.session_id
                    .as_deref()
                    .filter(|id| !id.is_empty())
                    .is_some_and(|id| id == s.session_id)
        });

        let workspace_name = c
            .workspace_name
            .clone()
            .or_else(|| matched_sess.map(|s| s.workspace_name.clone()))
            .unwrap_or_else(|| c.name.clone());

        let workspace = matched_sess
            .and_then(|s| s.host_workspace.as_ref())
            .filter(|p| p.is_dir())
            .cloned()
            .or_else(|| {
                c.workspace
                    .as_deref()
                    .filter(|w| !w.is_empty())
                    .map(PathBuf::from)
            })
            .or_else(|| known_workspaces.get(&workspace_name).cloned())
            .or_else(|| matched_sess.and_then(|s| s.host_workspace.clone()));

        let Some(workspace) = workspace else {
            continue;
        };
        let resolved_ws = resolve_path(&workspace);

        let profile = c
            .profile
            .clone()
            .filter(|p| !p.is_empty())
            .or_else(|| matched_sess.map(|s| s.profile.clone()))
            .unwrap_or_else(|| store.resolve_active_profile(&resolved_ws));

        let session_id = matched_sess
            .filter(|s| s.state_source != StateSource::Container)
            .map(|s| s.session_id.clone())
            .or_else(|| c.session_id.clone())
            .filter(|id| !id.is_empty() && !id.starts_with("container-"));

        let session_name = matched_sess
            .filter(|s| s.state_source != StateSource::Container)
            .map(AiSession::display_session_name)
            .filter(|n| !n.is_empty());

        let container_workspace_name = matched_sess
            .and_then(AiSession::container_workspace_mount_name)
            .or_else(|| c.workspace_name.clone());

        let ssh_agent_enabled = c
            .ssh_enabled
            .unwrap_or_else(|| store.should_mount_ssh_agent(&resolved_ws));
        let extra_mounts = c
            .extra_mounts
            .iter()
            .map(ContainerExtraMount::to_extra_mount)
            .collect();

        let term_pos = terminals
            .iter()
            .position(|t| !t.is_exited() && container_id_matches(&t.container_id, &c.id));
        let was_attached_in_terminal = term_pos.is_some();
        let was_active_terminal =
            active_term_cid.is_some_and(|cid| container_id_matches(cid, &c.id));

        let order_key = term_pos.unwrap_or(usize::MAX);
        entries.push((
            order_key,
            SuspendedSession {
                container_id: c.id.clone(),
                container_name: c.name.clone(),
                tool_id: tool.id().to_string(),
                profile,
                workspace: resolved_ws,
                workspace_name,
                container_workspace_name,
                session_id,
                session_name,
                ssh_agent_enabled,
                extra_mounts,
                was_attached_in_terminal,
                was_active_terminal,
            },
        ));
    }

    entries.sort_by_key(|(order_key, _)| *order_key);
    entries.into_iter().map(|(_, s)| s).collect()
}

pub fn suspend_targets_from_containers(containers: &[RunningContainer]) -> Vec<SuspendTarget> {
    containers
        .iter()
        .map(|c| {
            let tool = c.tool.as_deref().unwrap_or(&c.image);
            let ws = c.workspace_name.as_deref().unwrap_or(&c.name);
            SuspendTarget {
                container_id: c.id.clone(),
                label: format!("{tool}:{ws}"),
            }
        })
        .collect()
}

pub fn start_suspend_job(targets: Vec<SuspendTarget>) -> Receiver<SuspendEvent> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("ai-docker-suspend".into())
        .spawn(move || {
            let total = targets.len();
            if total == 0 {
                let _ = tx.send(SuspendEvent::Done { errors: Vec::new() });
                return;
            }

            let (done_tx, done_rx) = mpsc::channel::<(String, Result<(), String>)>();
            for target in targets {
                let dtx = done_tx.clone();
                let label = target.label;
                let cid = target.container_id;
                thread::spawn(move || {
                    let res = stop_container(&cid).map_err(|e| format!("{label}: {e}"));
                    let _ = dtx.send((label, res));
                });
            }
            drop(done_tx);

            let mut completed = 0usize;
            let mut errors = Vec::new();
            while let Ok((label, res)) = done_rx.recv() {
                completed += 1;
                if let Err(err) = res {
                    errors.push(err);
                }
                let _ = tx.send(SuspendEvent::Progress {
                    completed,
                    current_label: label,
                });
            }
            let _ = tx.send(SuspendEvent::Done { errors });
        })
        .ok();
    rx
}

pub fn start_restore_job(
    store: ProfileStore,
    sessions: Vec<SuspendedSession>,
    pty_rows: u16,
    pty_cols: u16,
) -> Receiver<RestoreEvent> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name("ai-docker-restore".into())
        .spawn(move || {
            if !docker_available() {
                let _ = tx.send(RestoreEvent::DockerUnavailable);
                return;
            }

            for (idx, entry) in sessions.into_iter().enumerate() {
                let result = restore_one_session(&store, &entry, pty_rows, pty_cols);
                let _ = tx.send(RestoreEvent::EntryDone {
                    completed: idx + 1,
                    session: Box::new(entry),
                    container_id: result,
                });
            }
            let _ = tx.send(RestoreEvent::Finished);
        })
        .ok();
    rx
}

fn restore_one_session(
    store: &ProfileStore,
    entry: &SuspendedSession,
    pty_rows: u16,
    pty_cols: u16,
) -> Result<String, String> {
    let tool =
        Tool::from_id(&entry.tool_id).ok_or_else(|| format!("Unknown tool '{}'", entry.tool_id))?;
    if !entry.workspace.is_dir() {
        return Err(format!(
            "Workspace directory missing: {}",
            store.format_display_path(&entry.workspace)
        ));
    }

    let opts = LaunchOptions {
        tool,
        workspace: entry.workspace.clone(),
        profile: entry.profile.clone(),
        resume_session_id: entry.session_id.clone(),
        start_mode: SessionStartMode::New,
        ssh_agent_enabled: entry.ssh_agent_enabled,
        container_workspace_name: entry.container_workspace_name.clone(),
        extra_mounts: entry.extra_mounts.clone(),
    };
    launch_tool_detached(store, &opts, pty_rows, pty_cols).map_err(|e| format!("{e}"))
}

fn start_container_restart_job(
    store: ProfileStore,
    entry: SuspendedSession,
    pty_rows: u16,
    pty_cols: u16,
    thread_name: &str,
    launch_detail: String,
) -> Receiver<RestartSshEvent> {
    let (tx, rx) = mpsc::channel();
    thread::Builder::new()
        .name(thread_name.into())
        .spawn(move || {
            if !docker_available() {
                let _ = tx.send(RestartSshEvent::Done {
                    entry: Box::new(entry),
                    result: Err("Docker daemon is not available.".into()),
                });
                return;
            }

            let label = format!("{}:{}", entry.tool_id, entry.workspace_name);
            let _ = tx.send(RestartSshEvent::Step(format!(
                "Stopping container {label} ({})...",
                entry.container_id
            )));
            if let Err(err) = stop_container(&entry.container_id) {
                let _ = tx.send(RestartSshEvent::Done {
                    entry: Box::new(entry),
                    result: Err(format!("Failed to stop container: {err}")),
                });
                return;
            }

            let _ = tx.send(RestartSshEvent::Step(format!(
                "Launching {label} {launch_detail}..."
            )));
            let result = restore_one_session(&store, &entry, pty_rows, pty_cols);
            let _ = tx.send(RestartSshEvent::Done {
                entry: Box::new(entry),
                result,
            });
        })
        .ok();
    rx
}

pub fn start_ssh_restart_job(
    store: ProfileStore,
    entry: SuspendedSession,
    pty_rows: u16,
    pty_cols: u16,
) -> Receiver<RestartSshEvent> {
    let target_state = if entry.ssh_agent_enabled { "ON" } else { "OFF" };
    start_container_restart_job(
        store,
        entry,
        pty_rows,
        pty_cols,
        "ai-docker-ssh-restart",
        format!("with SSH {target_state}"),
    )
}

pub fn start_mounts_restart_job(
    store: ProfileStore,
    entry: SuspendedSession,
    pty_rows: u16,
    pty_cols: u16,
) -> Receiver<RestartSshEvent> {
    let count = entry.extra_mounts.len();
    let detail = match count {
        0 => "with primary workspace only".to_string(),
        1 => "with 1 extra mount".to_string(),
        n => format!("with {n} extra mounts"),
    };
    start_container_restart_job(
        store,
        entry,
        pty_rows,
        pty_cols,
        "ai-docker-mounts-restart",
        detail,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::TokenUsage;
    use tempfile::TempDir;

    #[test]
    fn collect_suspended_sessions_preserves_tab_order_tool_mode_and_session_id() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let ws1 = home.join("ws1");
        let ws2 = home.join("ws2");
        std::fs::create_dir_all(&ws1).unwrap();
        std::fs::create_dir_all(&ws2).unwrap();

        let store = ProfileStore::with_home(home.clone());

        // Build two embedded terminals in order: ws2 active tab, then ws1
        let mut cmd1 = portable_pty::CommandBuilder::new("cat");
        cmd1.arg("-");
        let t_ws2 = EmbeddedTerminal::spawn_command(
            1,
            "ctr-2222".into(),
            "codex:ws2".into(),
            "~/ws2".into(),
            "default".into(),
            None,
            cmd1,
            24,
            80,
        )
        .unwrap();

        let mut cmd2 = portable_pty::CommandBuilder::new("cat");
        cmd2.arg("-");
        let t_ws1 = EmbeddedTerminal::spawn_command(
            2,
            "ctr-1111".into(),
            "claude:ws1".into(),
            "~/ws1".into(),
            "work".into(),
            None,
            cmd2,
            24,
            80,
        )
        .unwrap();

        let shared = home.join("shared-lib");
        std::fs::create_dir_all(&shared).unwrap();
        let c1 = RunningContainer {
            id: "ctr-1111".into(),
            name: "ai-claude-ws1".into(),
            image: "my-claude-image:latest".into(),
            status: "Up 2m".into(),
            tool: Some("claude-auto".into()),
            profile: Some("work".into()),
            workspace: Some(ws1.display().to_string()),
            workspace_name: Some("ws1".into()),
            session_id: None,
            ssh_enabled: None,
            extra_mounts: vec![ContainerExtraMount {
                host_path: shared.clone(),
                container_path: "/workspace/shared-lib".into(),
                read_only: true,
            }],
        };
        let c2 = RunningContainer {
            id: "ctr-2222".into(),
            name: "ai-codex-ws2".into(),
            image: "my-codex-image:latest".into(),
            status: "Up 5m".into(),
            tool: Some("codex".into()),
            profile: Some("default".into()),
            workspace: Some(ws2.display().to_string()),
            workspace_name: Some("ws2".into()),
            session_id: Some("codex-sess-2".into()),
            ssh_enabled: None,
            extra_mounts: Vec::new(),
        };
        let c3 = RunningContainer {
            id: "ctr-3333".into(),
            name: "ai-opencode-ws1".into(),
            image: "my-opencode-image:latest".into(),
            status: "Up 1m".into(),
            tool: Some("opencode".into()),
            profile: Some("default".into()),
            workspace: Some(ws1.display().to_string()),
            workspace_name: Some("ws1".into()),
            session_id: None,
            ssh_enabled: None,
            extra_mounts: Vec::new(),
        };

        let sess1 = AiSession {
            tool: SessionTool::Claude,
            session_id: "claude-sess-1".into(),
            custom_title: Some("auth-refactor".into()),
            slug: None,
            profile: "work".into(),
            project_dir_encoded: String::new(),
            container_cwd: Some("/workspace/legacy-ws1".into()),
            workspace_name: "ws1".into(),
            host_workspace: Some(ws1.clone()),
            host_workspace_exists: true,
            git_branch: None,
            summary: None,
            first_prompt: None,
            last_prompt: None,
            message_count: 2,
            tokens: TokenUsage::default(),
            started_at: None,
            updated_at: None,
            state: crate::sessions::SessionState::WaitingForInput,
            state_source: StateSource::Hook,
            live_container: Some(c1.clone()),
            recent_turns: Vec::new(),
            transcript_path: None,
        };

        let result = collect_suspended_sessions(
            &store,
            &[c1, c2, c3],
            &[sess1],
            &[t_ws2, t_ws1],
            0, // t_ws2 is active terminal tab
        );

        assert_eq!(result.len(), 3);
        // Tab 4 order preserved: ws2 (idx 0, active), ws1 (idx 1), then unattached ws1 opencode
        assert_eq!(result[0].container_id, "ctr-2222");
        assert!(result[0].was_attached_in_terminal);
        assert!(result[0].was_active_terminal);
        assert_eq!(result[0].session_id.as_deref(), Some("codex-sess-2"));

        assert_eq!(result[1].container_id, "ctr-1111");
        assert!(result[1].was_attached_in_terminal);
        assert!(!result[1].was_active_terminal);
        assert_eq!(result[1].tool_id, "claude-auto");
        assert_eq!(result[1].session_id.as_deref(), Some("claude-sess-1"));
        assert_eq!(result[1].session_name.as_deref(), Some("auth-refactor"));
        assert_eq!(
            result[1].container_workspace_name.as_deref(),
            Some("legacy-ws1")
        );
        assert_eq!(result[1].extra_mounts.len(), 1);
        assert_eq!(result[1].extra_mounts[0].host_path, shared);
        assert!(result[1].extra_mounts[0].read_only);

        assert_eq!(result[2].container_id, "ctr-3333");
        assert!(!result[2].was_attached_in_terminal);
        assert!(result[2].session_id.is_none());
    }
}
