use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const HOOK_SCRIPT_NAME: &str = "ai-docker-hook.sh";
pub const HOOK_CONTAINER_PATH: &str = "/root/.claude/ai-docker-hook.sh";
pub const STATUS_DIR_NAME: &str = "ai-docker-status";

const HOOK_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Notification",
    "Stop",
    "SessionEnd",
];

/// Hook script executed inside the Claude container by Claude Code lifecycle hooks.
/// Uses `jq` (preinstalled in Dockerfile.claude via apt-packages-common) and writes
/// atomic JSON snapshots into /root/.claude/ai-docker-status/<session_id>.json.
/// Always exits 0 so it never blocks or disrupts Claude Code.
const HOOK_SCRIPT_CONTENT: &str = r#"#!/usr/bin/env bash
# Managed by ai-docker — tracks live Claude Code session state for host monitoring.
set -u

EVENT="${1:-unknown}"
STATUS_DIR="/root/.claude/ai-docker-status"
mkdir -p "$STATUS_DIR" 2>/dev/null || exit 0

INPUT="$(cat 2>/dev/null || true)"
[ -z "$INPUT" ] && exit 0

if ! command -v jq >/dev/null 2>&1; then
  exit 0
fi

SESSION_ID="$(printf '%s' "$INPUT" | jq -r '.session_id // empty' 2>/dev/null || true)"
[ -z "$SESSION_ID" ] && exit 0
# Sanitize session_id so it is always a safe filename
SAFE_ID="$(printf '%s' "$SESSION_ID" | tr -cd 'A-Za-z0-9._-')"
[ -z "$SAFE_ID" ] && exit 0

HOOK_EVENT="$(printf '%s' "$INPUT" | jq -r '.hook_event_name // empty' 2>/dev/null || true)"
[ -z "$HOOK_EVENT" ] && HOOK_EVENT="$EVENT"
TOOL_NAME="$(printf '%s' "$INPUT" | jq -r '.tool_name // empty' 2>/dev/null || true)"
NOTIF_TYPE="$(printf '%s' "$INPUT" | jq -r '.notification_type // empty' 2>/dev/null || true)"
MESSAGE="$(printf '%s' "$INPUT" | jq -r '.message // empty' 2>/dev/null || true)"
CWD="$(printf '%s' "$INPUT" | jq -r '.cwd // empty' 2>/dev/null || true)"
NOW="$(date -u +"%Y-%m-%dT%H:%M:%SZ" 2>/dev/null || true)"
HOST_ID="$(hostname 2>/dev/null || true)"

STATUS="idle"
case "$HOOK_EVENT" in
  SessionStart)
    STATUS="idle"
    ;;
  UserPromptSubmit|PostToolUse)
    STATUS="thinking"
    ;;
  PreToolUse)
    STATUS="tool_use"
    ;;
  PermissionRequest)
    STATUS="waiting_permission"
    ;;
  Notification)
    case "$NOTIF_TYPE" in
      permission_prompt|elicitation_dialog)
        STATUS="waiting_permission"
        ;;
      idle_prompt)
        STATUS="waiting_input"
        ;;
      *)
        STATUS="notification"
        ;;
    esac
    ;;
  Stop)
    STATUS="waiting_input"
    ;;
  SessionEnd)
    STATUS="ended"
    ;;
esac

TMP_FILE="${STATUS_DIR}/${SAFE_ID}.json.tmp.$$"
OUT_FILE="${STATUS_DIR}/${SAFE_ID}.json"

jq -n \
  --arg session_id "$SESSION_ID" \
  --arg status "$STATUS" \
  --arg event "$HOOK_EVENT" \
  --arg tool_name "$TOOL_NAME" \
  --arg notification_type "$NOTIF_TYPE" \
  --arg message "$MESSAGE" \
  --arg cwd "$CWD" \
  --arg hostname "$HOST_ID" \
  --arg tmux_session "${TMUX_SESSION:-}" \
  --arg profile "${AI_DOCKER_PROFILE:-}" \
  --arg updated_at "$NOW" \
  '{
    session_id: $session_id,
    status: $status,
    event: $event,
    tool_name: (if $tool_name == "" then null else $tool_name end),
    notification_type: (if $notification_type == "" then null else $notification_type end),
    message: (if $message == "" then null else $message end),
    cwd: (if $cwd == "" then null else $cwd end),
    hostname: (if $hostname == "" then null else $hostname end),
    tmux_session: (if $tmux_session == "" then null else $tmux_session end),
    profile: (if $profile == "" then null else $profile end),
    updated_at: (if $updated_at == "" then null else $updated_at end)
  }' > "$TMP_FILE" 2>/dev/null && mv "$TMP_FILE" "$OUT_FILE" 2>/dev/null || rm -f "$TMP_FILE" 2>/dev/null

exit 0
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookStatus {
    pub session_id: String,
    pub status: String,
    pub event: String,
    pub tool_name: Option<String>,
    pub notification_type: Option<String>,
    pub message: Option<String>,
    pub cwd: Option<String>,
    pub hostname: Option<String>,
    pub tmux_session: Option<String>,
    pub profile: Option<String>,
    pub updated_at: Option<DateTime<Utc>>,
}

pub fn hook_script_path(claude_config_dir: &Path) -> PathBuf {
    claude_config_dir.join(HOOK_SCRIPT_NAME)
}

pub fn status_dir_path(claude_config_dir: &Path) -> PathBuf {
    claude_config_dir.join(STATUS_DIR_NAME)
}

pub fn settings_json_path(claude_config_dir: &Path) -> PathBuf {
    claude_config_dir.join("settings.json")
}

pub fn hooks_installed(claude_config_dir: &Path) -> bool {
    if !hook_script_path(claude_config_dir).is_file() {
        return false;
    }
    let Ok(content) = fs::read_to_string(settings_json_path(claude_config_dir)) else {
        return false;
    };
    content.contains(HOOK_CONTAINER_PATH)
}

/// Installs the ai-docker hook script and non-destructively merges hook entries
/// into `<claude_config_dir>/settings.json`, preserving all existing user settings and hooks.
pub fn install_hooks(claude_config_dir: &Path) -> Result<()> {
    fs::create_dir_all(claude_config_dir)
        .with_context(|| format!("Failed to create {}", claude_config_dir.display()))?;
    fs::create_dir_all(status_dir_path(claude_config_dir))?;

    let script_path = hook_script_path(claude_config_dir);
    fs::write(&script_path, HOOK_SCRIPT_CONTENT)
        .with_context(|| format!("Failed to write {}", script_path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755));
    }

    let settings_path = settings_json_path(claude_config_dir);
    let mut root = load_settings_object(&settings_path)?;

    let hooks_obj = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .context("Existing 'hooks' field in settings.json is not a JSON object")?;

    for &event in HOOK_EVENTS {
        // Invoke via `bash` so it works even on Windows bind mounts without +x bits.
        let cmd = format!("bash {HOOK_CONTAINER_PATH} {event}");
        let entry = json!({
            "hooks": [
                {
                    "type": "command",
                    "command": cmd,
                    "timeout": 5
                }
            ]
        });

        let arr = hooks_obj
            .entry(event)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .with_context(|| format!("Existing 'hooks.{event}' in settings.json is not an array"))?;

        // Remove any previous ai-docker managed entry for this event before appending fresh one
        arr.retain(|item| !is_managed_hook_entry(item));
        arr.push(entry);
    }

    write_settings_atomic(&settings_path, &Value::Object(root))
}

/// Removes ai-docker managed hooks from `settings.json` and deletes `ai-docker-hook.sh`,
/// leaving all other user settings and hooks intact.
pub fn uninstall_hooks(claude_config_dir: &Path) -> Result<()> {
    let script_path = hook_script_path(claude_config_dir);
    if script_path.exists() {
        let _ = fs::remove_file(&script_path);
    }

    let settings_path = settings_json_path(claude_config_dir);
    if !settings_path.is_file() {
        return Ok(());
    }

    let mut root = load_settings_object(&settings_path)?;
    let mut remove_hooks_key = false;

    if let Some(hooks_obj) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        let mut empty_events = Vec::new();
        for (event, value) in hooks_obj.iter_mut() {
            if let Some(arr) = value.as_array_mut() {
                arr.retain(|item| !is_managed_hook_entry(item));
                if arr.is_empty() {
                    empty_events.push(event.clone());
                }
            }
        }
        for event in empty_events {
            hooks_obj.remove(&event);
        }
        if hooks_obj.is_empty() {
            remove_hooks_key = true;
        }
    }

    if remove_hooks_key {
        root.remove("hooks");
    }

    write_settings_atomic(&settings_path, &Value::Object(root))
}

/// Loads all hook status snapshots written inside `<claude_config_dir>/ai-docker-status/`.
pub fn load_hook_statuses(claude_config_dir: &Path) -> HashMap<String, HookStatus> {
    let mut result = HashMap::new();
    let dir = status_dir_path(claude_config_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return result;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(content) = fs::read_to_string(&path) {
            if let Ok(status) = serde_json::from_str::<HookStatus>(&content) {
                result.insert(status.session_id.clone(), status);
            }
        }
    }
    result
}

fn is_managed_hook_entry(entry: &Value) -> bool {
    if let Some(hooks) = entry.get("hooks").and_then(Value::as_array) {
        return hooks.iter().any(|h| {
            h.get("command")
                .and_then(Value::as_str)
                .map(|c| c.contains(HOOK_CONTAINER_PATH))
                .unwrap_or(false)
        });
    }
    false
}

fn load_settings_object(path: &Path) -> Result<Map<String, Value>> {
    if !path.is_file() {
        return Ok(Map::new());
    }
    let content = fs::read_to_string(path)
        .with_context(|| format!("Failed to read {}", path.display()))?;
    if content.trim().is_empty() {
        return Ok(Map::new());
    }
    let parsed: Value = serde_json::from_str(&content)
        .with_context(|| format!("Failed to parse JSON in {}", path.display()))?;
    parsed
        .as_object()
        .cloned()
        .with_context(|| format!("Root of {} must be a JSON object", path.display()))
}

fn write_settings_atomic(path: &Path, value: &Value) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    let formatted = serde_json::to_string_pretty(value)?;
    fs::write(&tmp, format!("{formatted}\n"))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn install_and_uninstall_preserve_existing_user_settings_and_hooks() {
        let tmp = TempDir::new().unwrap();
        let claude_dir = tmp.path();
        let settings_path = settings_json_path(claude_dir);

        let initial = json!({
            "theme": "dark",
            "permissions": { "allow": ["Bash(git status)"] },
            "hooks": {
                "PreToolUse": [
                    {
                        "matcher": "Bash",
                        "hooks": [{ "type": "command", "command": "/usr/local/bin/my-custom-hook" }]
                    }
                ]
            }
        });
        fs::write(&settings_path, serde_json::to_string_pretty(&initial).unwrap()).unwrap();

        assert!(!hooks_installed(claude_dir));
        install_hooks(claude_dir).unwrap();
        assert!(hooks_installed(claude_dir));

        // Installing a second time should be idempotent (no duplicate entries)
        install_hooks(claude_dir).unwrap();
        let after_install: Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(after_install["theme"], "dark");
        let pre_tool = after_install["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre_tool.len(), 2);
        assert_eq!(
            pre_tool[0]["hooks"][0]["command"],
            "/usr/local/bin/my-custom-hook"
        );
        assert!(pre_tool[1]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .contains(HOOK_CONTAINER_PATH));

        // Uninstalling must keep user's custom hook and theme intact
        uninstall_hooks(claude_dir).unwrap();
        assert!(!hooks_installed(claude_dir));
        let after_uninstall: Value =
            serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
        assert_eq!(after_uninstall["theme"], "dark");
        let pre_tool_after = after_uninstall["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre_tool_after.len(), 1);
        assert_eq!(
            pre_tool_after[0]["hooks"][0]["command"],
            "/usr/local/bin/my-custom-hook"
        );
        assert!(after_uninstall["hooks"].get("Stop").is_none());
    }

    #[test]
    fn load_hook_statuses_reads_status_snapshots() {
        let tmp = TempDir::new().unwrap();
        let status_dir = status_dir_path(tmp.path());
        fs::create_dir_all(&status_dir).unwrap();
        let snapshot = json!({
            "session_id": "sess-123",
            "status": "waiting_permission",
            "event": "PermissionRequest",
            "tool_name": "Bash",
            "notification_type": null,
            "message": "Allow rm -rf?",
            "cwd": "/workspace/my-app",
            "hostname": "a1b2c3d4e5f6",
            "tmux_session": "my_app",
            "profile": "work",
            "updated_at": "2026-12-11T07:00:00Z"
        });
        fs::write(
            status_dir.join("sess-123.json"),
            serde_json::to_string(&snapshot).unwrap(),
        )
        .unwrap();

        let statuses = load_hook_statuses(tmp.path());
        let s = statuses.get("sess-123").unwrap();
        assert_eq!(s.status, "waiting_permission");
        assert_eq!(s.tool_name.as_deref(), Some("Bash"));
        assert_eq!(s.hostname.as_deref(), Some("a1b2c3d4e5f6"));
    }
}
