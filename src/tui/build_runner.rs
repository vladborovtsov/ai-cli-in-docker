use crate::docker::{build_command, Tool};
use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum BuildEvent {
    TargetStarted {
        index: usize,
        tool: Tool,
    },
    LogLine(String),
    TargetFinished {
        success: bool,
    },
    AllFinished {
        succeeded: Vec<Tool>,
        failed: Vec<Tool>,
        cancelled: bool,
    },
}

/// Runs `docker build` for one or more tools in a background child process,
/// streaming ANSI-cleaned lines into the TUI without blocking rendering or input.
pub struct BuildRunner {
    rx: mpsc::Receiver<BuildEvent>,
    cancel_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl BuildRunner {
    pub fn spawn(repo_dir: PathBuf, targets: Vec<Tool>, no_cache: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel_flag);

        let handle = thread::Builder::new()
            .name("ai-docker-build".into())
            .spawn(move || {
                run_build_loop(repo_dir, targets, no_cache, tx, cancel_bg);
            })
            .ok();

        Self {
            rx,
            cancel_flag,
            handle,
        }
    }

    pub fn try_recv(&self) -> Option<BuildEvent> {
        self.rx.try_recv().ok()
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelling(&self) -> bool {
        self.cancel_flag.load(Ordering::Relaxed)
    }
}

impl Drop for BuildRunner {
    fn drop(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        // Detach thread on drop if still tearing down child process so quitting TUI is instant;
        // the background thread kills the child within 50ms.
        let _ = self.handle.take();
    }
}

fn run_build_loop(
    repo_dir: PathBuf,
    targets: Vec<Tool>,
    no_cache: bool,
    tx: mpsc::Sender<BuildEvent>,
    cancel_flag: Arc<AtomicBool>,
) {
    let total = targets.len();
    let mut succeeded = Vec::new();
    let mut failed = Vec::new();
    let mut cancelled = false;

    for (idx, tool) in targets.into_iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }

        let _ = tx.send(BuildEvent::TargetStarted { index: idx, tool });
        let cache_flag = if no_cache { " --no-cache" } else { "" };
        let _ = tx.send(BuildEvent::LogLine(format!(
            "=== [{}/{}] docker build --pull{cache_flag} -f {} -t {} ===",
            idx + 1,
            total,
            tool.dockerfile_name(),
            tool.image_name()
        )));

        let mut cmd = match build_command(&repo_dir, tool, no_cache) {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(BuildEvent::LogLine(format!("Error: {e}")));
                failed.push(tool);
                let _ = tx.send(BuildEvent::TargetFinished { success: false });
                continue;
            }
        };

        // Use BUILDKIT_PROGRESS=plain so BuildKit outputs clean chronological lines
        // without cursor-control ANSI codes, while remaining harmless if DOCKER_BUILDKIT=0.
        cmd.env("BUILDKIT_PROGRESS", "plain")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(BuildEvent::LogLine(format!(
                    "Failed to spawn `docker build`: {e}"
                )));
                failed.push(tool);
                let _ = tx.send(BuildEvent::TargetFinished { success: false });
                continue;
            }
        };

        let out_handle = child.stdout.take().map(|stdout| {
            let tx_out = tx.clone();
            thread::spawn(move || pump_stream(stdout, tx_out))
        });
        let err_handle = child.stderr.take().map(|stderr| {
            let tx_err = tx.clone();
            thread::spawn(move || pump_stream(stderr, tx_err))
        });

        let exit_status = loop {
            if cancel_flag.load(Ordering::Relaxed) {
                cancelled = true;
                let _ = tx.send(BuildEvent::LogLine(
                    "--- Build cancelled by user; terminating docker build ---".to_string(),
                ));
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(e) => {
                    let _ = tx.send(BuildEvent::LogLine(format!("Error waiting on docker: {e}")));
                    break None;
                }
            }
        };

        if let Some(h) = out_handle {
            let _ = h.join();
        }
        if let Some(h) = err_handle {
            let _ = h.join();
        }

        if cancelled {
            failed.push(tool);
            let _ = tx.send(BuildEvent::TargetFinished { success: false });
            break;
        }

        let success = exit_status.map(|s| s.success()).unwrap_or(false);
        let code = exit_status.and_then(|s| s.code());
        if success {
            succeeded.push(tool);
            let _ = tx.send(BuildEvent::LogLine(format!(
                "--- Finished {} ({}) successfully ---",
                tool.display_name(),
                tool.image_name()
            )));
        } else {
            failed.push(tool);
            let _ = tx.send(BuildEvent::LogLine(format!(
                "--- Build failed for {} (exit code: {}) ---",
                tool.image_name(),
                code.map(|c| c.to_string())
                    .unwrap_or_else(|| "unknown".into())
            )));
        }

        let _ = tx.send(BuildEvent::TargetFinished { success });
    }

    let _ = tx.send(BuildEvent::AllFinished {
        succeeded,
        failed,
        cancelled,
    });
}

fn pump_stream<R: Read>(reader: R, tx: mpsc::Sender<BuildEvent>) {
    let mut buf_reader = BufReader::new(reader);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match buf_reader.read_until(b'\n', &mut raw) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&raw);
                let cleaned = strip_ansi_and_cr(&text);
                if tx.send(BuildEvent::LogLine(cleaned)).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

/// Strips ANSI CSI/OSC escape sequences and handles carriage-return (`\r`) overwrites
/// so piped Docker/apt/npm output renders cleanly inside a TUI paragraph.
pub fn strip_ansi_and_cr(input: &str) -> String {
    let trimmed = input.trim_end_matches('\n');
    // If a line contains '\r' progress updates (e.g. curl/apt progress bar), keep the final non-empty segment.
    let segment = if trimmed.contains('\r') {
        trimmed
            .rsplit('\r')
            .find(|part| !part.is_empty())
            .unwrap_or("")
    } else {
        trimmed
    };

    let mut out = String::with_capacity(segment.len());
    let mut chars = segment.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    // CSI sequence: skip until final byte in 0x40..=0x7E
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    // OSC sequence: skip until BEL (\x07) or ST (ESC \)
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else if ch == '\t' {
            out.push_str("    ");
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_ansi_and_cr_cleans_buildkit_output() {
        assert_eq!(
            strip_ansi_and_cr("\x1b[32m#5 DONE 1.2s\x1b[0m\n"),
            "#5 DONE 1.2s"
        );
        assert_eq!(
            strip_ansi_and_cr("Downloading 10%\rDownloading 55%\rDownloading 100%\r\n"),
            "Downloading 100%"
        );
        assert_eq!(
            strip_ansi_and_cr("\x1b]0;window title\x07plain\tline\n"),
            "plain    line"
        );
    }
}
