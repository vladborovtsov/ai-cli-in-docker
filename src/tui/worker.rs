use crate::config::{ProfileStore, TerminalRefreshMode};
use crate::docker::{
    check_image_statuses, list_running_containers, stop_container, ImageStatuses, RunningContainer,
};
use crate::hooks::{load_hook_statuses, status_dir_path, HookStatus};
use crate::sessions::{scan_all_sessions_cached, AiSession, SessionCache, SessionTool};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

pub const REFRESH_INTERVAL: Duration = Duration::from_millis(1500);
const BALANCED_HOOK_INTERVAL: Duration = Duration::from_secs(2);
const BALANCED_FULL_INTERVAL: Duration = Duration::from_secs(10);
const LOW_CPU_HOOK_INTERVAL: Duration = Duration::from_secs(5);
const LOW_CPU_FULL_INTERVAL: Duration = Duration::from_secs(30);
const IDLE_PAUSED_TIMEOUT: Duration = Duration::from_secs(3600);
const PRUNE_EVERY_N_TICKS: u64 = 20;

#[derive(Debug)]
pub enum WorkerCmd {
    Refresh {
        include_images: bool,
    },
    StopContainer {
        container_id: String,
    },
    SetTabContext {
        on_terminal_tab: bool,
        mode: TerminalRefreshMode,
    },
    Shutdown,
}

#[derive(Debug)]
pub enum WorkerEvent {
    Busy(bool),
    Snapshot {
        running_containers: Vec<RunningContainer>,
        all_sessions: Vec<AiSession>,
        image_statuses: Option<ImageStatuses>,
    },
    HookStates {
        hooks: Vec<(SessionTool, String, HashMap<String, HookStatus>)>,
    },
    ActionResult {
        message: String,
    },
}

pub struct RefreshWorker {
    cmd_tx: Sender<WorkerCmd>,
    event_rx: Receiver<WorkerEvent>,
    handle: Option<JoinHandle<()>>,
}

impl RefreshWorker {
    pub fn spawn(store: ProfileStore) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();

        let handle = thread::Builder::new()
            .name("ai-docker-refresh".to_string())
            .spawn(move || {
                worker_loop(store, cmd_rx, event_tx);
            })
            .expect("failed to spawn background refresh thread");

        // Trigger initial full refresh immediately so startup renders frame 1 right away.
        let _ = cmd_tx.send(WorkerCmd::Refresh {
            include_images: true,
        });

        Self {
            cmd_tx,
            event_rx,
            handle: Some(handle),
        }
    }

    pub fn trigger_refresh(&self, include_images: bool) {
        let _ = self.cmd_tx.send(WorkerCmd::Refresh { include_images });
    }

    pub fn stop_container(&self, container_id: String) {
        let _ = self.cmd_tx.send(WorkerCmd::StopContainer { container_id });
    }

    pub fn set_tab_context(&self, on_terminal_tab: bool, mode: TerminalRefreshMode) {
        let _ = self.cmd_tx.send(WorkerCmd::SetTabContext {
            on_terminal_tab,
            mode,
        });
    }

    pub fn try_recv(&self) -> Option<WorkerEvent> {
        self.event_rx.try_recv().ok()
    }

    pub fn shutdown(mut self) {
        let _ = self.cmd_tx.send(WorkerCmd::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for RefreshWorker {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WorkerCmd::Shutdown);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextTick {
    FullRefresh,
    HookPoll,
    PausedIdle,
}

fn compute_next_wait(
    on_terminal_tab: bool,
    mode: TerminalRefreshMode,
    elapsed_since_full: Duration,
) -> (Duration, NextTick) {
    if !on_terminal_tab || mode == TerminalRefreshMode::Fast {
        return (
            REFRESH_INTERVAL.saturating_sub(elapsed_since_full),
            NextTick::FullRefresh,
        );
    }
    let (hook_interval, full_interval) = match mode {
        TerminalRefreshMode::Balanced => (BALANCED_HOOK_INTERVAL, BALANCED_FULL_INTERVAL),
        TerminalRefreshMode::LowCpu => (LOW_CPU_HOOK_INTERVAL, LOW_CPU_FULL_INTERVAL),
        TerminalRefreshMode::Paused => return (IDLE_PAUSED_TIMEOUT, NextTick::PausedIdle),
        TerminalRefreshMode::Fast => unreachable!(),
    };
    let remaining_full = full_interval.saturating_sub(elapsed_since_full);
    if remaining_full <= hook_interval {
        (remaining_full, NextTick::FullRefresh)
    } else {
        (hook_interval, NextTick::HookPoll)
    }
}

type StatusDirFingerprint = (Option<SystemTime>, usize, Option<SystemTime>);

fn status_dir_fingerprint(status_dir: &Path) -> Option<StatusDirFingerprint> {
    let dir_mtime = fs::metadata(status_dir).ok()?.modified().ok();
    let mut count = 0usize;
    let mut max_file_mtime: Option<SystemTime> = None;
    if let Ok(entries) = fs::read_dir(status_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            count += 1;
            if let Ok(meta) = entry.metadata() {
                if let Ok(mtime) = meta.modified() {
                    max_file_mtime = Some(match max_file_mtime {
                        Some(cur) if cur >= mtime => cur,
                        _ => mtime,
                    });
                }
            }
        }
    }
    Some((dir_mtime, count, max_file_mtime))
}

fn collect_profile_fingerprints(
    store: &ProfileStore,
) -> HashMap<(SessionTool, String), StatusDirFingerprint> {
    let mut map = HashMap::new();
    for profile in store.list_profiles() {
        let paths = store.profile_paths(&profile);
        for (tool, dir) in [
            (SessionTool::Claude, status_dir_path(&paths.claude_config)),
            (SessionTool::Codex, status_dir_path(&paths.codex_config)),
            (
                SessionTool::OpenCode,
                status_dir_path(&paths.opencode_config),
            ),
            (
                SessionTool::Antigravity,
                status_dir_path(&paths.antigravity_config),
            ),
        ] {
            if let Some(fp) = status_dir_fingerprint(&dir) {
                map.insert((tool, profile.clone()), fp);
            }
        }
    }
    map
}

fn poll_changed_hook_statuses(
    store: &ProfileStore,
    prev_fingerprints: &mut HashMap<(SessionTool, String), StatusDirFingerprint>,
) -> Vec<(SessionTool, String, HashMap<String, HookStatus>)> {
    let current = collect_profile_fingerprints(store);
    let mut updates = Vec::new();

    for ((tool, profile), fp) in &current {
        if prev_fingerprints.get(&(*tool, profile.clone())) != Some(fp) {
            let paths = store.profile_paths(profile);
            let config_dir = match tool {
                SessionTool::Claude => &paths.claude_config,
                SessionTool::Codex => &paths.codex_config,
                SessionTool::OpenCode => &paths.opencode_config,
                SessionTool::Antigravity => &paths.antigravity_config,
            };
            let hooks = load_hook_statuses(config_dir);
            updates.push((*tool, profile.clone(), hooks));
        }
    }
    for (tool, profile) in prev_fingerprints.keys() {
        if !current.contains_key(&(*tool, profile.clone())) {
            updates.push((*tool, profile.clone(), HashMap::new()));
        }
    }

    *prev_fingerprints = current;
    updates
}

fn worker_loop(store: ProfileStore, cmd_rx: Receiver<WorkerCmd>, event_tx: Sender<WorkerEvent>) {
    let mut cache = SessionCache::new();
    let mut tick_count: u64 = 0;
    let mut on_terminal_tab = false;
    let mut terminal_mode = TerminalRefreshMode::Balanced;
    let mut last_full_refresh = Instant::now();
    let mut hook_fingerprints = HashMap::new();

    loop {
        let (wait_dur, next_tick) =
            compute_next_wait(on_terminal_tab, terminal_mode, last_full_refresh.elapsed());

        let mut pending: Vec<WorkerCmd> = Vec::new();
        match cmd_rx.recv_timeout(wait_dur) {
            Ok(cmd) => {
                pending.push(cmd);
                while let Ok(extra) = cmd_rx.try_recv() {
                    pending.push(extra);
                }
            }
            Err(RecvTimeoutError::Timeout) => match next_tick {
                NextTick::FullRefresh => {
                    pending.push(WorkerCmd::Refresh {
                        include_images: false,
                    });
                }
                NextTick::HookPoll => {
                    let changed = poll_changed_hook_statuses(&store, &mut hook_fingerprints);
                    if !changed.is_empty() {
                        let _ = event_tx.send(WorkerEvent::HookStates { hooks: changed });
                    }
                    continue;
                }
                NextTick::PausedIdle => continue,
            },
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let mut should_shutdown = false;
        let mut refresh_images: Option<bool> = None;
        let mut stops: Vec<String> = Vec::new();

        for cmd in pending {
            match cmd {
                WorkerCmd::Shutdown => {
                    should_shutdown = true;
                    break;
                }
                WorkerCmd::SetTabContext {
                    on_terminal_tab: tab_term,
                    mode,
                } => {
                    on_terminal_tab = tab_term;
                    terminal_mode = mode;
                }
                WorkerCmd::Refresh { include_images } => {
                    refresh_images = Some(refresh_images.unwrap_or(false) || include_images);
                }
                WorkerCmd::StopContainer { container_id } => {
                    stops.push(container_id);
                }
            }
        }

        if should_shutdown {
            break;
        }

        for cid in stops {
            let _ = event_tx.send(WorkerEvent::Busy(true));
            let message = match stop_container(&cid) {
                Ok(()) => format!("Stopped container {cid}."),
                Err(e) => format!("Failed to stop {cid}: {e}"),
            };
            let _ = event_tx.send(WorkerEvent::ActionResult { message });
            refresh_images.get_or_insert(false);
        }

        if let Some(include_images) = refresh_images {
            let _ = event_tx.send(WorkerEvent::Busy(true));
            run_refresh(&store, &mut cache, include_images, &event_tx);
            last_full_refresh = Instant::now();
            hook_fingerprints = collect_profile_fingerprints(&store);
            tick_count += 1;
            if tick_count.is_multiple_of(PRUNE_EVERY_N_TICKS) {
                cache.prune_missing();
            }
            let _ = event_tx.send(WorkerEvent::Busy(false));
        }
    }
}

fn run_refresh(
    store: &ProfileStore,
    cache: &mut SessionCache,
    include_images: bool,
    event_tx: &Sender<WorkerEvent>,
) {
    let running_containers = list_running_containers();
    let all_sessions = scan_all_sessions_cached(store, None, None, &running_containers, cache);
    let image_statuses = if include_images {
        Some(check_image_statuses())
    } else {
        None
    };

    let _ = event_tx.send(WorkerEvent::Snapshot {
        running_containers,
        all_sessions,
        image_statuses,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::SessionTool;
    use serde_json::json;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn worker_delivers_snapshot_asynchronously_and_shuts_down_cleanly() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();
        let proj = paths.claude_config.join("projects").join("-workspace-demo");
        fs::create_dir_all(&proj).unwrap();
        fs::write(
            proj.join("s-async.jsonl"),
            format!(
                "{}\n",
                json!({
                    "type": "user",
                    "sessionId": "s-async",
                    "cwd": "/workspace/demo",
                    "timestamp": "2026-12-12T08:00:00Z",
                    "message": { "role": "user", "content": "Async worker test" }
                })
            ),
        )
        .unwrap();

        let worker = RefreshWorker::spawn(store);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut received_snapshot = false;

        while std::time::Instant::now() < deadline {
            if let Some(WorkerEvent::Snapshot {
                all_sessions,
                image_statuses,
                ..
            }) = worker.try_recv()
            {
                assert!(image_statuses.is_some());
                assert_eq!(all_sessions.len(), 1);
                assert_eq!(all_sessions[0].tool, SessionTool::Claude);
                assert_eq!(all_sessions[0].session_id, "s-async");
                received_snapshot = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }

        assert!(received_snapshot, "Timed out waiting for async snapshot");
        worker.shutdown();
    }

    #[test]
    fn adaptive_wait_policy_matches_tab_and_mode() {
        // On Manager tabs (1-3), all modes use 1.5s FullRefresh regardless of TerminalRefreshMode
        assert_eq!(
            compute_next_wait(false, TerminalRefreshMode::Paused, Duration::ZERO),
            (REFRESH_INTERVAL, NextTick::FullRefresh)
        );
        // On Tab 4 Balanced: 2s hook poll until within 2s of 10s full refresh
        assert_eq!(
            compute_next_wait(true, TerminalRefreshMode::Balanced, Duration::from_secs(1)),
            (BALANCED_HOOK_INTERVAL, NextTick::HookPoll)
        );
        assert_eq!(
            compute_next_wait(true, TerminalRefreshMode::Balanced, Duration::from_secs(9)),
            (Duration::from_secs(1), NextTick::FullRefresh)
        );
        // On Tab 4 LowCpu: 5s hook poll, 30s full refresh
        assert_eq!(
            compute_next_wait(true, TerminalRefreshMode::LowCpu, Duration::from_secs(2)),
            (LOW_CPU_HOOK_INTERVAL, NextTick::HookPoll)
        );
        assert_eq!(
            compute_next_wait(true, TerminalRefreshMode::LowCpu, Duration::from_secs(28)),
            (Duration::from_secs(2), NextTick::FullRefresh)
        );
        // On Tab 4 Paused: long idle sleep
        assert_eq!(
            compute_next_wait(true, TerminalRefreshMode::Paused, Duration::from_secs(99)),
            (IDLE_PAUSED_TIMEOUT, NextTick::PausedIdle)
        );
    }

    #[test]
    fn lightweight_hook_poll_emits_only_when_status_dir_changes() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("default").unwrap();
        let status_dir = status_dir_path(&paths.claude_config);
        fs::create_dir_all(&status_dir).unwrap();

        let mut fingerprints = collect_profile_fingerprints(&store);
        // Nothing changed -> no emission
        assert!(poll_changed_hook_statuses(&store, &mut fingerprints).is_empty());

        // Write a new hook status JSON file -> detected once
        let hook_file = status_dir.join("sess-1.json");
        fs::write(
            &hook_file,
            json!({
                "session_id": "sess-1",
                "status": "waiting_permission",
                "event": "PermissionRequest",
                "tool_name": "Bash",
                "profile": "default",
                "hostname": "ai-ctr-1"
            })
            .to_string(),
        )
        .unwrap();

        let changed = poll_changed_hook_statuses(&store, &mut fingerprints);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].0, SessionTool::Claude);
        assert_eq!(changed[0].1, "default");
        assert_eq!(
            changed[0].2.get("sess-1").unwrap().status,
            "waiting_permission"
        );

        // Second poll with no further edits -> quiet again
        assert!(poll_changed_hook_statuses(&store, &mut fingerprints).is_empty());

        // Write a Codex hook status JSON file -> detected with SessionTool::Codex
        let codex_status_dir = status_dir_path(&paths.codex_config);
        fs::create_dir_all(&codex_status_dir).unwrap();
        fs::write(
            codex_status_dir.join("codex-1.json"),
            json!({
                "session_id": "codex-1",
                "status": "waiting_permission",
                "event": "PermissionRequest",
                "tool_name": "Bash",
                "profile": "default",
                "hostname": "ai-codex-1"
            })
            .to_string(),
        )
        .unwrap();

        let codex_changed = poll_changed_hook_statuses(&store, &mut fingerprints);
        assert_eq!(codex_changed.len(), 1);
        assert_eq!(codex_changed[0].0, SessionTool::Codex);
        assert_eq!(codex_changed[0].1, "default");
        assert_eq!(
            codex_changed[0].2.get("codex-1").unwrap().status,
            "waiting_permission"
        );

        // Write an OpenCode hook status JSON file -> detected with SessionTool::OpenCode
        let oc_status_dir = status_dir_path(&paths.opencode_config);
        fs::create_dir_all(&oc_status_dir).unwrap();
        fs::write(
            oc_status_dir.join("ses_oc_1.json"),
            json!({
                "session_id": "ses_oc_1",
                "status": "waiting_input",
                "event": "Stop",
                "profile": "default",
                "hostname": "ai-oc-1"
            })
            .to_string(),
        )
        .unwrap();

        let oc_changed = poll_changed_hook_statuses(&store, &mut fingerprints);
        assert_eq!(oc_changed.len(), 1);
        assert_eq!(oc_changed[0].0, SessionTool::OpenCode);
        assert_eq!(
            oc_changed[0].2.get("ses_oc_1").unwrap().status,
            "waiting_input"
        );

        // Write an Antigravity hook status JSON file -> detected with SessionTool::Antigravity
        let agy_status_dir = status_dir_path(&paths.antigravity_config);
        fs::create_dir_all(&agy_status_dir).unwrap();
        fs::write(
            agy_status_dir.join("conv-1.json"),
            json!({
                "session_id": "conv-1",
                "status": "tool_use",
                "event": "PreToolUse",
                "tool_name": "run_command",
                "profile": "default",
                "hostname": "ai-agy-1"
            })
            .to_string(),
        )
        .unwrap();

        let agy_changed = poll_changed_hook_statuses(&store, &mut fingerprints);
        assert_eq!(agy_changed.len(), 1);
        assert_eq!(agy_changed[0].0, SessionTool::Antigravity);
        assert_eq!(
            agy_changed[0].2.get("conv-1").unwrap().tool_name.as_deref(),
            Some("run_command")
        );
    }
}
