use crate::config::{NotificationOptions, NotifyFocusPolicy, DEFAULT_NTFY_TITLE_PREFIX};
use crate::sessions::{AiSession, SessionState};
use std::collections::HashMap;
use std::env;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NotifyEventKind {
    Permission,
    Ready,
    Test,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationPayload {
    pub kind: NotifyEventKind,
    pub title: String,
    pub body: String,
    pub ntfy_priority: &'static str,
    pub ntfy_tags: &'static str,
    pub is_test: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PendingTerminalNotify {
    pub osc_seq: Option<String>,
    pub bell: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchFeedback {
    pub is_test: bool,
    pub had_error: bool,
    pub summary: String,
}

enum DispatchCmd {
    Send {
        payload: NotificationPayload,
        opts: NotificationOptions,
    },
    Shutdown,
}

pub struct NotificationDispatcher {
    cmd_tx: Sender<DispatchCmd>,
    feedback_rx: Receiver<DispatchFeedback>,
    handle: Option<JoinHandle<()>>,
}

impl NotificationDispatcher {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<DispatchCmd>();
        let (feedback_tx, feedback_rx) = mpsc::channel::<DispatchFeedback>();

        let handle = thread::Builder::new()
            .name("ai-docker-notify".to_string())
            .spawn(move || {
                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        DispatchCmd::Shutdown => break,
                        DispatchCmd::Send { payload, opts } => {
                            let fb = execute_background_channels(&payload, &opts);
                            if let Some(feedback) = fb {
                                let _ = feedback_tx.send(feedback);
                            }
                        }
                    }
                }
            })
            .expect("failed to spawn notification dispatcher thread");

        Self {
            cmd_tx,
            feedback_rx,
            handle: Some(handle),
        }
    }

    pub fn dispatch_background(&self, payload: NotificationPayload, opts: NotificationOptions) {
        if !opts.channel_os_desktop && !opts.channel_ntfy && !payload.is_test {
            return;
        }
        let _ = self.cmd_tx.send(DispatchCmd::Send { payload, opts });
    }

    pub fn try_recv(&self) -> Option<DispatchFeedback> {
        self.feedback_rx.try_recv().ok()
    }

    pub fn shutdown(mut self) {
        let _ = self.cmd_tx.send(DispatchCmd::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for NotificationDispatcher {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(DispatchCmd::Shutdown);
    }
}

#[derive(Default)]
pub struct NotificationTracker {
    seeded: bool,
    last_states: HashMap<String, SessionState>,
    last_ready_sent: HashMap<String, Instant>,
}

impl NotificationTracker {
    pub fn seed_baseline(&mut self, sessions: &[AiSession]) {
        let mut states = HashMap::new();
        for sess in sessions {
            if let Some(cid) = sess.live_container.as_ref().map(|c| c.id.as_str()) {
                states.insert(cid.to_string(), sess.state.clone());
            }
        }
        self.last_states = states;
        self.seeded = true;
    }

    pub fn evaluate(
        &mut self,
        opts: &NotificationOptions,
        sessions: &[AiSession],
        active_terminal_container_id: Option<&str>,
        on_terminal_tab: bool,
    ) -> Vec<NotificationPayload> {
        if !self.seeded {
            self.seed_baseline(sessions);
            return Vec::new();
        }

        let mut next_states = HashMap::new();
        let mut out = Vec::new();
        let now = Instant::now();

        for sess in sessions {
            let Some(cid) = sess.live_container.as_ref().map(|c| c.id.as_str()) else {
                continue;
            };
            let prev = self.last_states.get(cid);
            next_states.insert(cid.to_string(), sess.state.clone());

            if !opts.any_channel_enabled() {
                continue;
            }

            let is_active_tab = on_terminal_tab
                && active_terminal_container_id.is_some_and(|active_cid| active_cid == cid);

            match &sess.state {
                SessionState::WaitingPermission { tool, message } => {
                    let entered_or_changed = prev != Some(&sess.state);
                    if entered_or_changed
                        && opts.notify_on_permission
                        && focus_allows(
                            NotifyEventKind::Permission,
                            opts.focus_policy,
                            is_active_tab,
                        )
                    {
                        out.push(build_permission_payload(
                            opts,
                            sess,
                            tool.as_deref(),
                            message.as_deref(),
                        ));
                    }
                }
                SessionState::WaitingForInput => {
                    let from_active_work = matches!(
                        prev,
                        Some(
                            SessionState::Thinking
                                | SessionState::RunningTool { .. }
                                | SessionState::WaitingPermission { .. }
                        )
                    );
                    if from_active_work
                        && opts.notify_on_ready
                        && focus_allows(NotifyEventKind::Ready, opts.focus_policy, is_active_tab)
                    {
                        let cooldown_ok = opts.cooldown_secs == 0
                            || self.last_ready_sent.get(cid).is_none_or(|last| {
                                now.duration_since(*last) >= Duration::from_secs(opts.cooldown_secs)
                            });
                        if cooldown_ok {
                            self.last_ready_sent.insert(cid.to_string(), now);
                            out.push(build_ready_payload(opts, sess));
                        }
                    }
                }
                _ => {}
            }
        }

        self.last_states = next_states;
        out
    }
}

pub fn focus_allows(
    kind: NotifyEventKind,
    policy: NotifyFocusPolicy,
    is_active_terminal: bool,
) -> bool {
    match policy {
        NotifyFocusPolicy::Always => true,
        NotifyFocusPolicy::Smart => match kind {
            NotifyEventKind::Permission | NotifyEventKind::Test => true,
            NotifyEventKind::Ready => !is_active_terminal,
        },
        NotifyFocusPolicy::BackgroundOnly => kind == NotifyEventKind::Test || !is_active_terminal,
    }
}

fn title_prefix(opts: &NotificationOptions) -> &str {
    let p = opts.ntfy_title_prefix.trim();
    if p.is_empty() {
        DEFAULT_NTFY_TITLE_PREFIX
    } else {
        p
    }
}

const MAX_NOTIFY_SESSION_NAME_CHARS: usize = 60;

fn last_path_segment(raw: &str) -> Option<&str> {
    raw.trim().rsplit(['/', '\\']).find(|seg| !seg.is_empty())
}

/// Short directory basename matching Tab 4's `terminal_tab_dir_name`
/// (prefers `host_workspace` / live container host path over dashed container mount names).
fn notification_workspace_name(sess: &AiSession) -> String {
    if let Some(host_ws) = &sess.host_workspace {
        if let Some(name) = last_path_segment(&host_ws.to_string_lossy()) {
            return name.to_string();
        }
    }
    if let Some(ctr_ws) = sess
        .live_container
        .as_ref()
        .and_then(|c| c.workspace.as_deref())
    {
        if let Some(name) = last_path_segment(ctr_ws) {
            return name.to_string();
        }
    }
    sess.workspace_name.clone()
}

/// Human-friendly conversation label matching Tab 4's `terminal_tab_meta`
/// (`custom_title` -> `slug` -> compact `first_prompt`/`last_prompt` -> short session ID).
fn notification_session_name(sess: &AiSession) -> String {
    let raw = sess
        .custom_title
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .or_else(|| {
            sess.slug
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        })
        .or_else(|| {
            sess.first_prompt
                .as_deref()
                .or(sess.last_prompt.as_deref())
                .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| sess.display_session_name());

    let mut chars = raw.chars();
    let truncated: String = chars.by_ref().take(MAX_NOTIFY_SESSION_NAME_CHARS).collect();
    if chars.next().is_some() {
        let mut out: String = truncated
            .chars()
            .take(MAX_NOTIFY_SESSION_NAME_CHARS.saturating_sub(1))
            .collect();
        out.push('…');
        out
    } else {
        truncated
    }
}

fn build_permission_payload(
    opts: &NotificationOptions,
    sess: &AiSession,
    tool: Option<&str>,
    message: Option<&str>,
) -> NotificationPayload {
    let prefix = title_prefix(opts);
    let subject_tool = tool.unwrap_or("Approval");
    let title = format!("{prefix} · PERM: {subject_tool}");
    let ws = notification_workspace_name(sess);
    let sess_name = notification_session_name(sess);
    let msg_part = message
        .map(|m| m.trim())
        .filter(|m| !m.is_empty())
        .map(|m| format!(" — {m}"))
        .unwrap_or_default();
    let body = format!(
        "[{} · {ws}] ({}) {sess_name}: waiting for approval{msg_part}",
        sess.tool.badge(),
        sess.profile
    );
    NotificationPayload {
        kind: NotifyEventKind::Permission,
        title,
        body,
        ntfy_priority: "high",
        ntfy_tags: "warning,robot",
        is_test: false,
    }
}

fn build_ready_payload(opts: &NotificationOptions, sess: &AiSession) -> NotificationPayload {
    let prefix = title_prefix(opts);
    let title = format!("{prefix} · Ready");
    let ws = notification_workspace_name(sess);
    let sess_name = notification_session_name(sess);
    let body = format!(
        "[{} · {ws}] ({}) {sess_name}: finished turn, waiting for input",
        sess.tool.badge(),
        sess.profile
    );
    NotificationPayload {
        kind: NotifyEventKind::Ready,
        title,
        body,
        ntfy_priority: "default",
        ntfy_tags: "white_check_mark,robot",
        is_test: false,
    }
}

pub fn build_test_payload(opts: &NotificationOptions) -> NotificationPayload {
    let prefix = title_prefix(opts);
    NotificationPayload {
        kind: NotifyEventKind::Test,
        title: format!("{prefix} · Test Notification"),
        body: "Multi-channel test alert from ai-docker.".to_string(),
        ntfy_priority: "default",
        ntfy_tags: "bell,robot",
        is_test: true,
    }
}

fn sanitize_osc_field(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_string()
}

pub fn format_osc_sequence(term_program: Option<&str>, title: &str, body: &str) -> String {
    let clean_title = sanitize_osc_field(title);
    let clean_body = sanitize_osc_field(body);
    let is_osc777 = term_program
        .map(|tp| {
            let low = tp.to_ascii_lowercase();
            low.contains("ghostty")
                || low.contains("wezterm")
                || low.contains("foot")
                || low.contains("rxvt")
        })
        .unwrap_or(false);

    if is_osc777 {
        let t = clean_title.replace(';', " ");
        format!("\x1b]777;notify;{t};{clean_body}\x07")
    } else if clean_title.is_empty() {
        format!("\x1b]9;{clean_body}\x07")
    } else {
        format!("\x1b]9;{clean_title} — {clean_body}\x07")
    }
}

pub fn build_pending_terminal_notify(
    opts: &NotificationOptions,
    payload: &NotificationPayload,
) -> Option<PendingTerminalNotify> {
    if !opts.channel_terminal_osc && !opts.channel_terminal_bell {
        return None;
    }
    let osc_seq = if opts.channel_terminal_osc {
        let tp = env::var("TERM_PROGRAM").ok();
        Some(format_osc_sequence(
            tp.as_deref(),
            &payload.title,
            &payload.body,
        ))
    } else {
        None
    };
    Some(PendingTerminalNotify {
        osc_seq,
        bell: opts.channel_terminal_bell,
    })
}

fn curl_escape_quoted(raw: &str) -> String {
    raw.chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect::<String>()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

pub fn build_curl_config_input(
    url: &str,
    payload: &NotificationPayload,
    token: Option<&str>,
) -> String {
    let mut cfg = String::new();
    cfg.push_str(&format!("url = \"{}\"\n", curl_escape_quoted(url)));
    cfg.push_str(&format!(
        "header = \"Title: {}\"\n",
        curl_escape_quoted(&payload.title)
    ));
    cfg.push_str(&format!(
        "header = \"Priority: {}\"\n",
        curl_escape_quoted(payload.ntfy_priority)
    ));
    cfg.push_str(&format!(
        "header = \"Tags: {}\"\n",
        curl_escape_quoted(payload.ntfy_tags)
    ));
    if let Some(tok) = token {
        let trimmed = tok.trim();
        if !trimmed.is_empty() {
            cfg.push_str(&format!(
                "header = \"Authorization: Bearer {}\"\n",
                curl_escape_quoted(trimmed)
            ));
        }
    }
    cfg
}

fn execute_background_channels(
    payload: &NotificationPayload,
    opts: &NotificationOptions,
) -> Option<DispatchFeedback> {
    let mut parts: Vec<String> = Vec::new();
    let mut had_error = false;

    if payload.is_test {
        if opts.channel_terminal_osc {
            parts.push("OSC: sent".to_string());
        }
        if opts.channel_terminal_bell {
            parts.push("Bell: sent".to_string());
        }
    }

    if opts.channel_os_desktop {
        match send_os_desktop(
            &payload.title,
            &payload.body,
            payload.kind,
            opts.sound_enabled,
        ) {
            Ok(()) => parts.push("Desktop: ok".to_string()),
            Err(e) => {
                had_error = true;
                parts.push(format!("Desktop err: {e}"));
            }
        }
    }

    if opts.channel_ntfy {
        match send_ntfy(payload, opts) {
            Ok(status) => parts.push(format!("ntfy: {status}")),
            Err(e) => {
                had_error = true;
                parts.push(format!("ntfy err: {e}"));
            }
        }
    }

    if parts.is_empty() && !payload.is_test {
        return None;
    }

    if parts.is_empty() {
        return Some(DispatchFeedback {
            is_test: true,
            had_error: true,
            summary: "No channels enabled.".to_string(),
        });
    }

    Some(DispatchFeedback {
        is_test: payload.is_test,
        had_error,
        summary: parts.join(" | "),
    })
}

fn send_ntfy(payload: &NotificationPayload, opts: &NotificationOptions) -> Result<String, String> {
    let Some(url) = opts.ntfy_post_url() else {
        return Err("missing topic or invalid http/https server URL".to_string());
    };
    let token = opts.effective_ntfy_token();
    let cfg_input = build_curl_config_input(&url, payload, token.as_deref());

    let curl_bin = if cfg!(target_os = "windows") {
        "curl.exe"
    } else {
        "curl"
    };

    let mut child = Command::new(curl_bin)
        .args([
            "--silent",
            "--show-error",
            "--max-time",
            "8",
            "-w",
            "\n%{http_code}",
            "--config",
            "-",
            "--data-raw",
        ])
        .arg(&payload.body)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to run {curl_bin}: {e}"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(cfg_input.as_bytes())
            .map_err(|e| format!("curl stdin error: {e}"))?;
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("curl wait failed: {e}"))?;

    let stdout_str = String::from_utf8_lossy(&output.stdout);
    let stderr_str = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        let msg = stderr_str.trim();
        return Err(if msg.is_empty() {
            format!("curl exited with {}", output.status)
        } else {
            msg.to_string()
        });
    }

    let mut lines: Vec<&str> = stdout_str.trim_end().lines().collect();
    let code = lines.pop().unwrap_or("").trim();
    if code.starts_with('2') && code.len() == 3 {
        Ok(format!("HTTP {code}"))
    } else {
        let body_msg = lines.join(" ");
        if body_msg.trim().is_empty() {
            Err(format!("HTTP {code}"))
        } else {
            Err(format!("HTTP {code}: {}", body_msg.trim()))
        }
    }
}

#[cfg(target_os = "macos")]
fn send_os_desktop(
    title: &str,
    body: &str,
    _kind: NotifyEventKind,
    sound_enabled: bool,
) -> Result<(), String> {
    let mut script = String::from(
        "on run argv\n  set msgBody to item 1 of argv\n  set msgTitle to item 2 of argv\n",
    );
    if sound_enabled {
        script
            .push_str("  display notification msgBody with title msgTitle sound name \"Glass\"\n");
    } else {
        script.push_str("  display notification msgBody with title msgTitle\n");
    }
    script.push_str("end run");

    let out = Command::new("osascript")
        .arg("-e")
        .arg(&script)
        .arg("--")
        .arg(body)
        .arg(title)
        .output()
        .map_err(|e| format!("osascript failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("exit {}", out.status)
        } else {
            err
        })
    }
}

#[cfg(target_os = "linux")]
fn send_os_desktop(
    title: &str,
    body: &str,
    kind: NotifyEventKind,
    _sound_enabled: bool,
) -> Result<(), String> {
    let urgency = match kind {
        NotifyEventKind::Permission => "critical",
        NotifyEventKind::Ready | NotifyEventKind::Test => "normal",
    };
    let out = Command::new("notify-send")
        .args([
            "--app-name=ai-docker",
            "--urgency",
            urgency,
            "--",
            title,
            body,
        ])
        .output()
        .map_err(|e| format!("notify-send not found/failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("exit {}", out.status)
        } else {
            err
        })
    }
}

#[cfg(target_os = "windows")]
fn send_os_desktop(
    title: &str,
    body: &str,
    _kind: NotifyEventKind,
    sound_enabled: bool,
) -> Result<(), String> {
    fn xml_escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    }
    let sound_xml = if sound_enabled {
        ""
    } else {
        "<audio silent=\"true\"/>"
    };
    let t = xml_escape(title);
    let b = xml_escape(body);
    let ps = format!(
        "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; \
         $xml = New-Object Windows.Data.Xml.Dom.XmlDocument; \
         $xml.LoadXml('<toast><visual><binding template=\"ToastGeneric\"><text>{t}</text><text>{b}</text></binding></visual>{sound_xml}</toast>'); \
         $toast = [Windows.UI.Notifications.ToastNotification]::new($xml); \
         [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('ai-docker').Show($toast)"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output()
        .map_err(|e| format!("powershell toast failed: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            format!("exit {}", out.status)
        } else {
            err
        })
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn send_os_desktop(
    _title: &str,
    _body: &str,
    _kind: NotifyEventKind,
    _sound_enabled: bool,
) -> Result<(), String> {
    Err("desktop notifications unsupported on this OS".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::RunningContainer;
    use crate::sessions::{SessionTool, StateSource, TokenUsage};

    fn live_sess(cid: &str, state: SessionState) -> AiSession {
        AiSession {
            tool: SessionTool::Claude,
            session_id: format!("sess-{cid}"),
            custom_title: Some("feat-auth".into()),
            slug: None,
            profile: "work".into(),
            project_dir_encoded: String::new(),
            container_cwd: Some("/workspace/api".into()),
            workspace_name: "api".into(),
            host_workspace: None,
            host_workspace_exists: true,
            git_branch: Some("main".into()),
            summary: None,
            first_prompt: None,
            last_prompt: None,
            message_count: 2,
            tokens: TokenUsage::default(),
            started_at: None,
            updated_at: None,
            state,
            state_source: StateSource::Hook,
            live_container: Some(RunningContainer {
                id: cid.into(),
                name: format!("ai-claude-{cid}"),
                image: "my-claude-image:latest".into(),
                status: "Up 1m".into(),
                tool: Some("claude".into()),
                profile: Some("work".into()),
                workspace: Some("/tmp/api".into()),
                workspace_name: Some("api".into()),
                session_id: Some(format!("sess-{cid}")),
                ssh_enabled: Some(false),
                extra_mounts: Vec::new(),
            }),
            recent_turns: vec![],
            transcript_path: None,
        }
    }

    #[test]
    fn tracker_suppresses_startup_baseline_and_fires_on_transitions_and_cooldown() {
        let mut tracker = NotificationTracker::default();
        let opts = NotificationOptions {
            channel_os_desktop: true,
            cooldown_secs: 60,
            ..Default::default()
        };

        // Initial baseline containing an already-ready session and an already-waiting-perm session does NOT flood
        let initial = vec![
            live_sess("c1", SessionState::WaitingForInput),
            live_sess(
                "c2",
                SessionState::WaitingPermission {
                    tool: Some("Bash".into()),
                    message: None,
                },
            ),
        ];
        assert!(tracker.evaluate(&opts, &initial, None, false).is_empty());

        // Staying in the exact same WaitingPermission does not re-fire
        assert!(tracker.evaluate(&opts, &initial, None, false).is_empty());

        // c1 starts Thinking -> no notification yet
        let thinking = vec![live_sess("c1", SessionState::Thinking)];
        assert!(tracker.evaluate(&opts, &thinking, None, false).is_empty());

        // c1 finishes Thinking -> WaitingForInput => fires Ready notification
        let ready = vec![live_sess("c1", SessionState::WaitingForInput)];
        let emitted = tracker.evaluate(&opts, &ready, None, false);
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].kind, NotifyEventKind::Ready);
        assert!(emitted[0].title.contains("Ready"));
        assert!(emitted[0].body.contains("feat-auth"));

        // Rapid second cycle Thinking -> Ready within 60s cooldown is suppressed
        assert!(tracker.evaluate(&opts, &thinking, None, false).is_empty());
        assert!(tracker.evaluate(&opts, &ready, None, false).is_empty());

        // Entering WaitingPermission fires immediately regardless of Ready cooldown
        let perm = vec![live_sess(
            "c1",
            SessionState::WaitingPermission {
                tool: Some("Write".into()),
                message: Some("Edit config.rs".into()),
            },
        )];
        let emitted_perm = tracker.evaluate(&opts, &perm, None, false);
        assert_eq!(emitted_perm.len(), 1);
        assert_eq!(emitted_perm[0].kind, NotifyEventKind::Permission);
        assert!(emitted_perm[0].title.contains("PERM: Write"));
        assert!(emitted_perm[0].body.contains("Edit config.rs"));
    }

    #[test]
    fn tracker_respects_focus_policy_when_on_tab4() {
        let mut tracker = NotificationTracker::default();
        let base = vec![live_sess("c1", SessionState::Thinking)];
        let smart = NotificationOptions {
            channel_ntfy: true,
            focus_policy: NotifyFocusPolicy::Smart,
            cooldown_secs: 0,
            ..Default::default()
        };
        assert!(tracker.evaluate(&smart, &base, Some("c1"), true).is_empty());

        // Active Tab 4 Ready is suppressed under Smart focus policy
        let ready = vec![live_sess("c1", SessionState::WaitingForInput)];
        assert!(tracker
            .evaluate(&smart, &ready, Some("c1"), true)
            .is_empty());

        // Active Tab 4 Permission STILL fires under Smart policy
        let perm = vec![live_sess(
            "c1",
            SessionState::WaitingPermission {
                tool: Some("Bash".into()),
                message: None,
            },
        )];
        assert_eq!(tracker.evaluate(&smart, &perm, Some("c1"), true).len(), 1);

        // BackgroundOnly suppresses Permission when viewing active Tab 4
        let bg_only = NotificationOptions {
            focus_policy: NotifyFocusPolicy::BackgroundOnly,
            ..smart
        };
        let perm2 = vec![live_sess(
            "c1",
            SessionState::WaitingPermission {
                tool: Some("Edit".into()),
                message: None,
            },
        )];
        assert!(tracker
            .evaluate(&bg_only, &perm2, Some("c1"), true)
            .is_empty());
        // Different container ("c2") still fires
        let perm_other = vec![live_sess(
            "c2",
            SessionState::WaitingPermission {
                tool: Some("Edit".into()),
                message: None,
            },
        )];
        assert_eq!(
            tracker
                .evaluate(&bg_only, &perm_other, Some("c1"), true)
                .len(),
            1
        );
    }

    #[test]
    fn osc_and_curl_config_formatting_are_sanitized() {
        let iterm = format_osc_sequence(Some("iTerm.app"), "ai-docker\n · PERM", "msg\x07!");
        assert_eq!(iterm, "\x1b]9;ai-docker · PERM — msg!\x07");

        let ghostty = format_osc_sequence(Some("ghostty"), "ai;docker", "hello");
        assert_eq!(ghostty, "\x1b]777;notify;ai docker;hello\x07");

        let payload = NotificationPayload {
            kind: NotifyEventKind::Permission,
            title: "ai-docker · \"PERM\"\nLine2".into(),
            body: "Approve".into(),
            ntfy_priority: "high",
            ntfy_tags: "warning,robot",
            is_test: false,
        };
        let cfg = build_curl_config_input("https://ntfy.sh/topic", &payload, Some("tk_abc"));
        assert!(cfg.contains("url = \"https://ntfy.sh/topic\"\n"));
        assert!(cfg.contains("header = \"Title: ai-docker · \\\"PERM\\\"Line2\"\n"));
        assert!(cfg.contains("header = \"Priority: high\"\n"));
        assert!(cfg.contains("header = \"Authorization: Bearer tk_abc\"\n"));
    }

    #[test]
    fn notifications_use_short_workspace_basename_and_prompt_fallback_like_tab4() {
        let opts = NotificationOptions::default();
        let mut sess = live_sess("c9", SessionState::WaitingForInput);
        sess.workspace_name = "IdeaProjects-ClientA-my-service".into();
        sess.host_workspace = Some(std::path::PathBuf::from(
            "/Users/dev/IdeaProjects/ClientA/my-service",
        ));
        sess.custom_title = None;
        sess.slug = None;
        sess.first_prompt = Some("  Investigate   token\nrefresh race  ".into());

        let ready = build_ready_payload(&opts, &sess);
        assert!(
            ready
                .body
                .contains("[CLAUDE · my-service] (work) Investigate token refresh race:"),
            "unexpected ready body: {}",
            ready.body
        );
        assert!(!ready.body.contains("IdeaProjects-ClientA"));

        let perm = build_permission_payload(&opts, &sess, Some("Bash"), Some("Run tests"));
        assert!(
            perm.body
                .contains("[CLAUDE · my-service] (work) Investigate token refresh race:"),
            "unexpected perm body: {}",
            perm.body
        );

        // Falls back to live_container.workspace basename when host_workspace is None
        sess.host_workspace = None;
        sess.live_container.as_mut().unwrap().workspace =
            Some("C:\\Users\\dev\\Work\\nested-repo".into());
        assert_eq!(notification_workspace_name(&sess), "nested-repo");
    }
}
