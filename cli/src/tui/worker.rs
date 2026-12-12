use crate::config::ProfileStore;
use crate::docker::{
    check_image_statuses, list_running_containers, stop_container, ImageStatuses, RunningContainer,
};
use crate::sessions::{scan_all_sessions_cached, AiSession, SessionCache};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const REFRESH_INTERVAL: Duration = Duration::from_millis(1500);
const PRUNE_EVERY_N_TICKS: u64 = 20;

#[derive(Debug)]
pub enum WorkerCmd {
    Refresh { include_images: bool },
    StopContainer { container_id: String },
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
    ActionResult {
        message: String,
    },
}

pub struct RefreshWorker {
    cmd_tx: Sender<WorkerCmd>,
    event_rx: Receiver<WorkerEvent>,
    paused: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl RefreshWorker {
    pub fn spawn(store: ProfileStore) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
        let paused = Arc::new(AtomicBool::new(false));
        let paused_worker = Arc::clone(&paused);

        let handle = thread::Builder::new()
            .name("ai-docker-refresh".to_string())
            .spawn(move || {
                worker_loop(store, cmd_rx, event_tx, paused_worker);
            })
            .expect("failed to spawn background refresh thread");

        // Trigger initial full refresh immediately so startup renders frame 1 right away.
        let _ = cmd_tx.send(WorkerCmd::Refresh {
            include_images: true,
        });

        Self {
            cmd_tx,
            event_rx,
            paused,
            handle: Some(handle),
        }
    }

    pub fn trigger_refresh(&self, include_images: bool) {
        let _ = self.cmd_tx.send(WorkerCmd::Refresh { include_images });
    }

    pub fn stop_container(&self, container_id: String) {
        let _ = self.cmd_tx.send(WorkerCmd::StopContainer { container_id });
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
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

fn worker_loop(
    store: ProfileStore,
    cmd_rx: Receiver<WorkerCmd>,
    event_tx: Sender<WorkerEvent>,
    paused: Arc<AtomicBool>,
) {
    let mut cache = SessionCache::new();
    let mut tick_count: u64 = 0;

    loop {
        let next_cmd = match cmd_rx.recv_timeout(REFRESH_INTERVAL) {
            Ok(cmd) => cmd,
            Err(RecvTimeoutError::Timeout) => {
                if paused.load(Ordering::SeqCst) {
                    continue;
                }
                WorkerCmd::Refresh {
                    include_images: false,
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        };

        match next_cmd {
            WorkerCmd::Shutdown => break,
            WorkerCmd::StopContainer { container_id } => {
                let _ = event_tx.send(WorkerEvent::Busy(true));
                let message = match stop_container(&container_id) {
                    Ok(()) => format!("Stopped container {container_id}."),
                    Err(e) => format!("Failed to stop {container_id}: {e}"),
                };
                let _ = event_tx.send(WorkerEvent::ActionResult { message });
                // Immediately refresh after stop so UI updates right away
                if !paused.load(Ordering::SeqCst) {
                    run_refresh(&store, &mut cache, false, &event_tx);
                }
                let _ = event_tx.send(WorkerEvent::Busy(false));
            }
            WorkerCmd::Refresh { mut include_images } => {
                // Coalesce any queued Refresh requests while preserving Stop/Shutdown
                let mut deferred_stop: Option<String> = None;
                let mut should_shutdown = false;
                while let Ok(extra) = cmd_rx.try_recv() {
                    match extra {
                        WorkerCmd::Refresh {
                            include_images: img,
                        } => {
                            include_images |= img;
                        }
                        WorkerCmd::StopContainer { container_id } => {
                            deferred_stop = Some(container_id);
                        }
                        WorkerCmd::Shutdown => {
                            should_shutdown = true;
                            break;
                        }
                    }
                }
                if should_shutdown {
                    break;
                }

                if let Some(cid) = deferred_stop {
                    let _ = event_tx.send(WorkerEvent::Busy(true));
                    let message = match stop_container(&cid) {
                        Ok(()) => format!("Stopped container {cid}."),
                        Err(e) => format!("Failed to stop {cid}: {e}"),
                    };
                    let _ = event_tx.send(WorkerEvent::ActionResult { message });
                }

                if paused.load(Ordering::SeqCst) {
                    let _ = event_tx.send(WorkerEvent::Busy(false));
                    continue;
                }

                let _ = event_tx.send(WorkerEvent::Busy(true));
                run_refresh(&store, &mut cache, include_images, &event_tx);
                tick_count += 1;
                if tick_count % PRUNE_EVERY_N_TICKS == 0 {
                    cache.prune_missing();
                }
                let _ = event_tx.send(WorkerEvent::Busy(false));
            }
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
            if let Some(ev) = worker.try_recv() {
                if let WorkerEvent::Snapshot {
                    all_sessions,
                    image_statuses,
                    ..
                } = ev
                {
                    assert!(image_statuses.is_some());
                    assert_eq!(all_sessions.len(), 1);
                    assert_eq!(all_sessions[0].tool, SessionTool::Claude);
                    assert_eq!(all_sessions[0].session_id, "s-async");
                    received_snapshot = true;
                    break;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }

        assert!(received_snapshot, "Timed out waiting for async snapshot");
        worker.shutdown();
    }
}
