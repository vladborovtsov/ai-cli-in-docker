use base64::Engine;
use std::env;
use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardCopyFeedback {
    pub char_count: usize,
    pub line_count: usize,
    pub error: Option<String>,
    pub osc52_passthrough: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LocalClipboardOutcome {
    Copied,
    Unavailable,
    Failed(String),
}

/// Dedicated background worker that writes copied terminal text to the host OS pasteboard
/// without blocking the PTY reader or TUI render loop.
pub struct ClipboardBridge {
    tx: Option<Sender<String>>,
    feedback_rx: Receiver<ClipboardCopyFeedback>,
    handle: Option<JoinHandle<()>>,
}

impl ClipboardBridge {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<String>();
        let (fb_tx, feedback_rx) = mpsc::channel::<ClipboardCopyFeedback>();
        let handle = thread::Builder::new()
            .name("ai-docker-clipboard".into())
            .spawn(move || {
                while let Ok(mut text) = rx.recv() {
                    // Coalesce bursts so rapid selections always land the latest text cleanly.
                    while let Ok(newer) = rx.try_recv() {
                        text = newer;
                    }
                    if text.is_empty() {
                        continue;
                    }
                    let outcome = write_system_clipboard(&text);
                    let feedback =
                        build_copy_feedback(&text, outcome, is_ssh_session(), is_outer_tmux());
                    let _ = fb_tx.send(feedback);
                }
            })
            .ok();

        Self {
            tx: Some(tx),
            feedback_rx,
            handle,
        }
    }

    pub fn copy(&self, text: String) {
        if text.is_empty() {
            return;
        }
        if let Some(tx) = &self.tx {
            let _ = tx.send(text);
        }
    }

    pub fn try_recv(&self) -> Option<ClipboardCopyFeedback> {
        self.feedback_rx.try_recv().ok()
    }

    pub fn shutdown(mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub fn count_copied_lines(text: &str) -> usize {
    let trimmed = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    trimmed.split('\n').count().max(1)
}

/// Formats a compact Tab 4 top-right status pill that fits cleanly even on narrow 50-column views.
pub fn format_copy_badge(char_count: usize, line_count: usize, is_error: bool) -> String {
    if is_error {
        return " [COPY ERR] ".to_string();
    }
    if line_count > 1 {
        format!(" [COPIED {line_count}L] ")
    } else if char_count >= 1000 {
        format!(" [COPIED {:.1}k] ", char_count as f64 / 1000.0)
    } else {
        format!(" [COPIED {char_count}c] ")
    }
}

/// Encodes UTF-8 text as an OSC 52 escape sequence for the outer host terminal
/// (wrapping in tmux DCS passthrough when the host shell itself runs inside `$TMUX`).
pub fn format_host_osc52(text: &str, in_outer_tmux: bool) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    if in_outer_tmux {
        format!("\x1bPtmux;\x1b\x1b]52;c;{encoded}\x07\x1b\\")
    } else {
        format!("\x1b]52;c;{encoded}\x07")
    }
}

fn build_copy_feedback(
    text: &str,
    outcome: LocalClipboardOutcome,
    ssh_session: bool,
    outer_tmux: bool,
) -> ClipboardCopyFeedback {
    let char_count = text.chars().count();
    let line_count = count_copied_lines(text);

    match outcome {
        LocalClipboardOutcome::Copied => ClipboardCopyFeedback {
            char_count,
            line_count,
            error: None,
            osc52_passthrough: ssh_session.then(|| format_host_osc52(text, outer_tmux)),
        },
        LocalClipboardOutcome::Unavailable => ClipboardCopyFeedback {
            char_count,
            line_count,
            error: None,
            osc52_passthrough: Some(format_host_osc52(text, outer_tmux)),
        },
        LocalClipboardOutcome::Failed(err) => ClipboardCopyFeedback {
            char_count,
            line_count,
            error: if ssh_session { None } else { Some(err) },
            osc52_passthrough: Some(format_host_osc52(text, outer_tmux)),
        },
    }
}

fn is_ssh_session() -> bool {
    env::var_os("SSH_TTY").is_some_and(|v| !v.is_empty())
        || env::var_os("SSH_CONNECTION").is_some_and(|v| !v.is_empty())
}

fn is_outer_tmux() -> bool {
    env::var_os("TMUX").is_some_and(|v| !v.is_empty())
}

#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
fn run_clipboard_cmd(
    program: &str,
    args: &[&str],
    envs: &[(&str, &str)],
    bytes: &[u8],
) -> Result<bool, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in envs {
        cmd.env(k, v);
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("{program}: {e}")),
    };

    if let Some(mut stdin) = child.stdin.take() {
        if let Err(e) = stdin.write_all(bytes) {
            if e.kind() != io::ErrorKind::BrokenPipe {
                let _ = child.wait();
                return Err(format!("{program} stdin write failed: {e}"));
            }
        }
    }

    let status = child
        .wait()
        .map_err(|e| format!("{program} wait failed: {e}"))?;
    if status.success() {
        Ok(true)
    } else {
        Err(format!("{program} exited with status {status}"))
    }
}

#[cfg(target_os = "macos")]
fn write_system_clipboard(text: &str) -> LocalClipboardOutcome {
    match run_clipboard_cmd("pbcopy", &[], &[("LC_CTYPE", "UTF-8")], text.as_bytes()) {
        Ok(true) => LocalClipboardOutcome::Copied,
        Ok(false) => LocalClipboardOutcome::Unavailable,
        Err(e) => LocalClipboardOutcome::Failed(e),
    }
}

#[cfg(target_os = "linux")]
fn write_system_clipboard(text: &str) -> LocalClipboardOutcome {
    let bytes = text.as_bytes();
    let mut last_err: Option<String> = None;

    if env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        match run_clipboard_cmd("wl-copy", &[], &[], bytes) {
            Ok(true) => return LocalClipboardOutcome::Copied,
            Ok(false) => {}
            Err(e) => last_err = Some(e),
        }
    }

    if env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
        for (prog, args) in [
            ("xclip", &["-selection", "clipboard", "-i"][..]),
            ("xsel", &["--clipboard", "--input"][..]),
        ] {
            match run_clipboard_cmd(prog, args, &[], bytes) {
                Ok(true) => return LocalClipboardOutcome::Copied,
                Ok(false) => {}
                Err(e) => last_err = Some(e),
            }
        }
    }

    if env::var_os("WSL_DISTRO_NAME").is_some_and(|v| !v.is_empty())
        || env::var_os("WSL_INTEROP").is_some_and(|v| !v.is_empty())
    {
        match run_clipboard_cmd("clip.exe", &[], &[], bytes) {
            Ok(true) => return LocalClipboardOutcome::Copied,
            Ok(false) => {}
            Err(e) => last_err = Some(e),
        }
    }

    match last_err {
        Some(e) => LocalClipboardOutcome::Failed(e),
        None => LocalClipboardOutcome::Unavailable,
    }
}

#[cfg(target_os = "windows")]
fn write_system_clipboard(text: &str) -> LocalClipboardOutcome {
    let bytes = text.as_bytes();
    let mut last_err: Option<String> = None;

    if text.is_ascii() {
        match run_clipboard_cmd("clip.exe", &[], &[], bytes) {
            Ok(true) => return LocalClipboardOutcome::Copied,
            Ok(false) => {}
            Err(e) => last_err = Some(e),
        }
    }

    let ps_args = [
        "-NoProfile",
        "-STA",
        "-Command",
        "[Console]::InputEncoding = [System.Text.UTF8Encoding]::new($false); \
         Set-Clipboard -Value ([Console]::In.ReadToEnd())",
    ];
    match run_clipboard_cmd("powershell", &ps_args, &[], bytes) {
        Ok(true) => return LocalClipboardOutcome::Copied,
        Ok(false) => {}
        Err(e) => last_err = Some(e),
    }

    if !text.is_ascii() {
        match run_clipboard_cmd("clip.exe", &[], &[], bytes) {
            Ok(true) => return LocalClipboardOutcome::Copied,
            Ok(false) => {}
            Err(e) => last_err = Some(e),
        }
    }

    match last_err {
        Some(e) => LocalClipboardOutcome::Failed(e),
        None => LocalClipboardOutcome::Unavailable,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn write_system_clipboard(_text: &str) -> LocalClipboardOutcome {
    LocalClipboardOutcome::Unavailable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_copy_badge_and_line_counts_are_compact() {
        assert_eq!(count_copied_lines("hello"), 1);
        assert_eq!(count_copied_lines("hello\n"), 1);
        assert_eq!(count_copied_lines("a\nb"), 2);
        assert_eq!(count_copied_lines("a\nb\r\n"), 2);

        assert_eq!(format_copy_badge(42, 1, false), " [COPIED 42c] ");
        assert_eq!(format_copy_badge(1250, 1, false), " [COPIED 1.2k] ");
        assert_eq!(format_copy_badge(80, 3, false), " [COPIED 3L] ");
        assert_eq!(format_copy_badge(10, 1, true), " [COPY ERR] ");
    }

    #[test]
    fn format_host_osc52_and_ssh_fallback_routing_work() {
        assert_eq!(format_host_osc52("hello", false), "\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(
            format_host_osc52("hello", true),
            "\x1bPtmux;\x1b\x1b]52;c;aGVsbG8=\x07\x1b\\"
        );

        // Local desktop with working OS clipboard: no redundant OSC 52
        let local_ok = build_copy_feedback("hi", LocalClipboardOutcome::Copied, false, false);
        assert!(local_ok.error.is_none());
        assert!(local_ok.osc52_passthrough.is_none());
        assert_eq!(local_ok.char_count, 2);
        assert_eq!(local_ok.line_count, 1);

        // SSH session: emits OSC 52 even if remote OS clipboard succeeded
        let ssh_ok = build_copy_feedback("hi", LocalClipboardOutcome::Copied, true, false);
        assert!(ssh_ok.error.is_none());
        assert_eq!(
            ssh_ok.osc52_passthrough.as_deref(),
            Some("\x1b]52;c;aGk=\x07")
        );

        // Headless Linux without xclip/wl-copy: falls back cleanly to OSC 52 without error
        let headless = build_copy_feedback("hi", LocalClipboardOutcome::Unavailable, false, true);
        assert!(headless.error.is_none());
        assert_eq!(
            headless.osc52_passthrough.as_deref(),
            Some("\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\")
        );

        // Local clipboard binary error: surfaces error locally while still trying OSC 52 fallback
        let local_err = build_copy_feedback(
            "hi",
            LocalClipboardOutcome::Failed("pbcopy failed".into()),
            false,
            false,
        );
        assert_eq!(local_err.error.as_deref(), Some("pbcopy failed"));
        assert!(local_err.osc52_passthrough.is_some());
    }
}
