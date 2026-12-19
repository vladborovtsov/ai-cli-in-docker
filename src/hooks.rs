use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const HOOK_SCRIPT_NAME: &str = "ai-docker-hook.sh";
pub const HOOK_CONTAINER_PATH: &str = "/root/.claude/ai-docker-hook.sh";
pub const CODEX_HOOK_CONTAINER_PATH: &str = "/root/.codex/ai-docker-hook.sh";
pub const AGY_HOOK_CONTAINER_PATH: &str = "/root/.gemini/ai-docker-hook.sh";
pub const STATUS_DIR_NAME: &str = "ai-docker-status";
pub const OPENCODE_PLUGIN_DIR_NAME: &str = "plugins";
pub const OPENCODE_PLUGIN_FILE_NAME: &str = "ai-docker-hook.js";
const OPENCODE_PLUGIN_MARKER: &str = "// Managed by ai-docker — tracks live OpenCode session state";

const OPENCODE_PLUGIN_CONTENT: &str = r#"// Managed by ai-docker — tracks live OpenCode session state for host monitoring.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const PLUGIN_DIR = path.dirname(fileURLToPath(import.meta.url));
const STATUS_DIR =
  process.env.AI_DOCKER_STATUS_DIR || path.resolve(PLUGIN_DIR, "..", "ai-docker-status");

function safeId(raw) {
  if (!raw || typeof raw !== "string") return "";
  return raw.replace(/[^A-Za-z0-9._-]/g, "");
}

function writeStatus(sessionID, cwd, status, eventName, toolName = null, message = null) {
  try {
    const sid = safeId(sessionID);
    if (!sid) return;
    fs.mkdirSync(STATUS_DIR, { recursive: true });
    const payload = {
      session_id: sessionID,
      status,
      event: eventName,
      tool_name: toolName || null,
      notification_type: null,
      message: message || null,
      cwd: cwd || null,
      hostname: os.hostname() || null,
      tmux_session: process.env.TMUX_SESSION || null,
      profile: process.env.AI_DOCKER_PROFILE || null,
      updated_at: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
    };
    const tmp = path.join(STATUS_DIR, `${sid}.json.tmp.${process.pid}`);
    const out = path.join(STATUS_DIR, `${sid}.json`);
    fs.writeFileSync(tmp, JSON.stringify(payload) + "\n");
    fs.renameSync(tmp, out);
  } catch {
    // Never interrupt OpenCode execution on hook status write failure.
  }
}

export const AiDockerHook = async (ctx) => {
  let activeCwd = (ctx && ctx.directory) || process.cwd() || os.homedir();
  const sessionDirs = new Map();
  const cwdFor = (sid) => (sid && sessionDirs.get(sid)) || activeCwd;

  return {
    "tool.execute.before": async (input) => {
      const sid = input && input.sessionID;
      if (sid) {
        writeStatus(sid, cwdFor(sid), "tool_use", "PreToolUse", input.tool || null);
      }
    },
    "tool.execute.after": async (input) => {
      const sid = input && input.sessionID;
      if (sid) {
        writeStatus(sid, cwdFor(sid), "thinking", "PostToolUse", input.tool || null);
      }
    },
    event: async ({ event }) => {
      if (!event || !event.type) return;
      const props = event.properties || {};
      switch (event.type) {
        case "session.created": {
          const info = props.info || {};
          const sid = info.id || props.sessionID;
          if (info.directory) {
            activeCwd = info.directory;
            if (sid) sessionDirs.set(sid, info.directory);
          }
          if (sid) {
            writeStatus(sid, cwdFor(sid), "idle", "SessionStart");
          }
          break;
        }
        case "permission.asked":
        case "permission.updated": {
          const sid = props.sessionID;
          if (sid) {
            const toolName = props.permission || props.title || "Approval";
            const patterns = Array.isArray(props.patterns) ? props.patterns.join(" ") : "";
            const msg = patterns || props.title || null;
            writeStatus(sid, cwdFor(sid), "waiting_permission", "PermissionRequest", toolName, msg);
          }
          break;
        }
        case "question.asked": {
          const sid = props.sessionID;
          if (sid) {
            writeStatus(sid, cwdFor(sid), "waiting_permission", "PermissionRequest", "Question");
          }
          break;
        }
        case "permission.replied":
        case "question.replied":
        case "question.rejected": {
          const sid = props.sessionID;
          if (sid) {
            writeStatus(sid, cwdFor(sid), "thinking", "PostToolUse");
          }
          break;
        }
        case "session.status": {
          const sid = props.sessionID;
          const statusType = props.status && props.status.type;
          if (sid && (statusType === "busy" || statusType === "retry")) {
            writeStatus(sid, cwdFor(sid), "thinking", "UserPromptSubmit");
          } else if (sid && statusType === "idle") {
            writeStatus(sid, cwdFor(sid), "waiting_input", "Stop");
          }
          break;
        }
        case "session.idle":
        case "session.error": {
          const sid = props.sessionID;
          if (sid) {
            writeStatus(sid, cwdFor(sid), "waiting_input", "Stop");
          }
          break;
        }
        case "session.deleted": {
          const sid = (props.info && props.info.id) || props.sessionID;
          if (sid) {
            writeStatus(sid, cwdFor(sid), "ended", "SessionEnd");
            sessionDirs.delete(sid);
          }
          break;
        }
      }
    },
  };
};
"#;

struct HookEventSpec {
    event: &'static str,
    timeout: u64,
    codex_snake: &'static str,
    codex_trusted_hash: &'static str,
}

const CLAUDE_HOOK_SPECS: &[HookEventSpec] = &[
    HookEventSpec {
        event: "SessionStart",
        timeout: 5,
        codex_snake: "",
        codex_trusted_hash: "",
    },
    HookEventSpec {
        event: "UserPromptSubmit",
        timeout: 5,
        codex_snake: "",
        codex_trusted_hash: "",
    },
    HookEventSpec {
        event: "PreToolUse",
        timeout: 5,
        codex_snake: "",
        codex_trusted_hash: "",
    },
    HookEventSpec {
        event: "PostToolUse",
        timeout: 5,
        codex_snake: "",
        codex_trusted_hash: "",
    },
    HookEventSpec {
        event: "PermissionRequest",
        timeout: 5,
        codex_snake: "",
        codex_trusted_hash: "",
    },
    HookEventSpec {
        event: "Notification",
        timeout: 5,
        codex_snake: "",
        codex_trusted_hash: "",
    },
    HookEventSpec {
        event: "Stop",
        timeout: 5,
        codex_snake: "",
        codex_trusted_hash: "",
    },
    HookEventSpec {
        event: "SessionEnd",
        timeout: 5,
        codex_snake: "",
        codex_trusted_hash: "",
    },
];

const CODEX_HOOK_SPECS: &[HookEventSpec] = &[
    HookEventSpec {
        event: "SessionStart",
        timeout: 5,
        codex_snake: "session_start",
        codex_trusted_hash:
            "sha256:deb6ec594e830c96f6d853f808081d45fe4ab81afe01447c043564b99f27d7a5",
    },
    HookEventSpec {
        event: "UserPromptSubmit",
        timeout: 5,
        codex_snake: "user_prompt_submit",
        codex_trusted_hash:
            "sha256:1c99029f6866059cdc1456f4af33ec1b1b566318a458acdd0c80aad3566e1b85",
    },
    HookEventSpec {
        event: "PreToolUse",
        timeout: 5,
        codex_snake: "pre_tool_use",
        codex_trusted_hash:
            "sha256:4092c7580fd250823aaf485db26bc31eb209f70fed74d0f6698d03d14a0ee5f7",
    },
    HookEventSpec {
        event: "PostToolUse",
        timeout: 5,
        codex_snake: "post_tool_use",
        codex_trusted_hash:
            "sha256:7d5d2cf39681ae55865ee64e2d15b3cb616dc222ff53c689c9f380a01d8339be",
    },
    HookEventSpec {
        event: "PermissionRequest",
        timeout: 5,
        codex_snake: "permission_request",
        codex_trusted_hash:
            "sha256:fd0a4736a6d1ef7e2e93c59346c5e3dfc7caad0ad4d1aba9944329916567e265",
    },
    HookEventSpec {
        event: "Stop",
        timeout: 5,
        codex_snake: "stop",
        codex_trusted_hash:
            "sha256:916fee40970141496b96cd3ce5314c03de8b8a501ffe34d214d700d0fd773109",
    },
    HookEventSpec {
        event: "Interrupt",
        timeout: 3,
        codex_snake: "interrupt",
        codex_trusted_hash:
            "sha256:77f4b495c2269ab75a5f48e981ded58eae0bd903fbc690763d4b00c11a0ed953",
    },
    HookEventSpec {
        event: "SessionEnd",
        timeout: 3,
        codex_snake: "session_end",
        codex_trusted_hash:
            "sha256:c79205fba4525201a738b01483bdac82e3fe8ba1eaf089651910c00a87f9ce46",
    },
];

/// Hook script executed inside Claude, Codex, or Antigravity containers by CLI lifecycle hooks.
/// Uses `jq` (preinstalled via apt-packages-common) and writes atomic JSON snapshots
/// into `<config_dir>/ai-docker-status/<session_id>.json`.
/// Always exits 0 so it never blocks or disrupts the CLI (emits `{}` stdout for Antigravity).
const HOOK_SCRIPT_CONTENT: &str = r#"#!/usr/bin/env bash
# Managed by ai-docker — tracks live Claude Code, Codex CLI & Antigravity CLI session state.
set -u

EVENT="${1:-unknown}"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
STATUS_DIR="${AI_DOCKER_STATUS_DIR:-${SCRIPT_DIR}/ai-docker-status}"

IS_AGY=0
case "$SCRIPT_DIR" in
  /root/.gemini|*/antigravity-cli-docker-config) IS_AGY=1 ;;
esac
finish() {
  [ "$IS_AGY" = "1" ] && printf '{}\n'
  exit 0
}

mkdir -p "$STATUS_DIR" 2>/dev/null || finish

INPUT="$(cat 2>/dev/null || true)"
[ -z "$INPUT" ] && finish

if ! command -v jq >/dev/null 2>&1; then
  finish
fi

AGY_CONV_ID="$(printf '%s' "$INPUT" | jq -r '.conversationId // empty' 2>/dev/null || true)"
[ -n "$AGY_CONV_ID" ] && IS_AGY=1

SESSION_ID="$(printf '%s' "$INPUT" | jq -r '.session_id // .thread_id // .conversation_id // .conversationId // empty' 2>/dev/null || true)"
[ -z "$SESSION_ID" ] && SESSION_ID="${CODEX_SESSION_ID:-}"
[ -z "$SESSION_ID" ] && finish
# Sanitize session_id so it is always a safe filename
SAFE_ID="$(printf '%s' "$SESSION_ID" | tr -cd 'A-Za-z0-9._-')"
[ -z "$SAFE_ID" ] && finish

HOOK_EVENT="$(printf '%s' "$INPUT" | jq -r '.hook_event_name // .hookEventName // empty' 2>/dev/null || true)"
[ -z "$HOOK_EVENT" ] && HOOK_EVENT="$EVENT"
TOOL_NAME="$(printf '%s' "$INPUT" | jq -r '.tool_name // .toolCall.name // empty' 2>/dev/null || true)"
NOTIF_TYPE="$(printf '%s' "$INPUT" | jq -r '.notification_type // empty' 2>/dev/null || true)"
MESSAGE="$(printf '%s' "$INPUT" | jq -r '.message // empty' 2>/dev/null || true)"
CWD="$(printf '%s' "$INPUT" | jq -r '.cwd // .workspace_cwd // (.workspacePaths[0] // empty)' 2>/dev/null || true)"
TERM_REASON="$(printf '%s' "$INPUT" | jq -r '.terminationReason // empty' 2>/dev/null || true)"
NOW="$(date -u +"%Y-%m-%dT%H:%M:%SZ" 2>/dev/null || true)"
HOST_ID="$(hostname 2>/dev/null || true)"

STATUS="idle"
case "$HOOK_EVENT" in
  SessionStart|Interrupt)
    STATUS="idle"
    ;;
  UserPromptSubmit|PostToolUse|PreInvocation|PostInvocation)
    STATUS="thinking"
    ;;
  PreToolUse)
    if [ "$IS_AGY" = "1" ] && [ "$TOOL_NAME" = "ask_question" ]; then
      STATUS="waiting_permission"
      TOOL_NAME="Question"
    else
      STATUS="tool_use"
    fi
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
    if [ "$TERM_REASON" = "USER_CANCELED" ]; then
      STATUS="idle"
    else
      STATUS="waiting_input"
    fi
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

finish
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

pub fn codex_hooks_json_path(codex_config_dir: &Path) -> PathBuf {
    codex_config_dir.join("hooks.json")
}

pub fn codex_config_toml_path(codex_config_dir: &Path) -> PathBuf {
    codex_config_dir.join("config.toml")
}

pub fn opencode_plugin_path(opencode_config_dir: &Path) -> PathBuf {
    opencode_config_dir
        .join(OPENCODE_PLUGIN_DIR_NAME)
        .join(OPENCODE_PLUGIN_FILE_NAME)
}

pub fn agy_hooks_json_path(agy_config_dir: &Path) -> PathBuf {
    agy_config_dir.join("config").join("hooks.json")
}

pub fn hooks_installed(claude_config_dir: &Path) -> bool {
    check_hooks_installed(
        claude_config_dir,
        &settings_json_path(claude_config_dir),
        HOOK_CONTAINER_PATH,
    )
}

pub fn codex_hooks_installed(codex_config_dir: &Path) -> bool {
    check_hooks_installed(
        codex_config_dir,
        &codex_hooks_json_path(codex_config_dir),
        CODEX_HOOK_CONTAINER_PATH,
    )
}

pub fn opencode_hooks_installed(opencode_config_dir: &Path) -> bool {
    let plugin = opencode_plugin_path(opencode_config_dir);
    let Ok(content) = fs::read_to_string(plugin) else {
        return false;
    };
    content.contains(OPENCODE_PLUGIN_MARKER)
}

pub fn agy_hooks_installed(agy_config_dir: &Path) -> bool {
    check_hooks_installed(
        agy_config_dir,
        &agy_hooks_json_path(agy_config_dir),
        AGY_HOOK_CONTAINER_PATH,
    )
}

fn check_hooks_installed(config_dir: &Path, json_path: &Path, container_script: &str) -> bool {
    if !hook_script_path(config_dir).is_file() {
        return false;
    }
    let Ok(content) = fs::read_to_string(json_path) else {
        return false;
    };
    content.contains(container_script)
}

fn write_hook_script(config_dir: &Path) -> Result<()> {
    fs::create_dir_all(config_dir)
        .with_context(|| format!("Failed to create {}", config_dir.display()))?;
    fs::create_dir_all(status_dir_path(config_dir))?;

    let script_path = hook_script_path(config_dir);
    fs::write(&script_path, HOOK_SCRIPT_CONTENT)
        .with_context(|| format!("Failed to write {}", script_path.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

fn upsert_hooks_json(
    json_path: &Path,
    container_script: &str,
    specs: &[HookEventSpec],
) -> Result<Vec<(&'static str, usize, &'static str)>> {
    let mut root = load_settings_object(json_path)?;
    let hooks_obj = root
        .entry("hooks")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .with_context(|| {
            format!(
                "Existing 'hooks' field in {} is not a JSON object",
                json_path.display()
            )
        })?;

    let mut installed_positions = Vec::with_capacity(specs.len());
    for spec in specs {
        // Invoke via `bash` so it works even on Windows bind mounts without +x bits.
        let cmd = format!("bash {container_script} {}", spec.event);
        let entry = json!({
            "hooks": [
                {
                    "type": "command",
                    "command": cmd,
                    "timeout": spec.timeout
                }
            ]
        });

        let arr = hooks_obj
            .entry(spec.event)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .with_context(|| {
                format!(
                    "Existing 'hooks.{}' in {} is not an array",
                    spec.event,
                    json_path.display()
                )
            })?;

        arr.retain(|item| !is_managed_hook_entry(item, container_script));
        let group_idx = arr.len();
        arr.push(entry);
        installed_positions.push((spec.codex_snake, group_idx, spec.codex_trusted_hash));
    }

    write_settings_atomic(json_path, &Value::Object(root))?;
    Ok(installed_positions)
}

fn remove_hooks_json(json_path: &Path, container_script: &str) -> Result<()> {
    if !json_path.is_file() {
        return Ok(());
    }

    let mut root = load_settings_object(json_path)?;
    let mut remove_hooks_key = false;

    if let Some(hooks_obj) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        let mut empty_events = Vec::new();
        for (event, value) in hooks_obj.iter_mut() {
            if let Some(arr) = value.as_array_mut() {
                arr.retain(|item| !is_managed_hook_entry(item, container_script));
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

    write_settings_atomic(json_path, &Value::Object(root))
}

/// Installs the ai-docker hook script and non-destructively merges hook entries
/// into `<claude_config_dir>/settings.json`, preserving all existing user settings and hooks.
pub fn install_hooks(claude_config_dir: &Path) -> Result<()> {
    write_hook_script(claude_config_dir)?;
    let settings_path = settings_json_path(claude_config_dir);
    upsert_hooks_json(&settings_path, HOOK_CONTAINER_PATH, CLAUDE_HOOK_SPECS)?;
    Ok(())
}

/// Removes ai-docker managed hooks from `settings.json` and deletes `ai-docker-hook.sh`,
/// leaving all other user settings and hooks intact.
pub fn uninstall_hooks(claude_config_dir: &Path) -> Result<()> {
    let script_path = hook_script_path(claude_config_dir);
    if script_path.exists() {
        let _ = fs::remove_file(&script_path);
    }
    remove_hooks_json(&settings_json_path(claude_config_dir), HOOK_CONTAINER_PATH)
}

/// Installs the ai-docker hook script, merges hook entries into `<codex_config_dir>/hooks.json`,
/// and registers `[hooks.state]` trust hashes in `<codex_config_dir>/config.toml` so Codex runs
/// ai-docker hooks cleanly without bypassing project hook trust.
pub fn install_codex_hooks(codex_config_dir: &Path) -> Result<()> {
    write_hook_script(codex_config_dir)?;
    let hooks_path = codex_hooks_json_path(codex_config_dir);
    let positions = upsert_hooks_json(&hooks_path, CODEX_HOOK_CONTAINER_PATH, CODEX_HOOK_SPECS)?;
    let config_toml_path = codex_config_toml_path(codex_config_dir);
    update_codex_config_toml_trust(&config_toml_path, &positions)
}

/// Removes ai-docker managed hooks from Codex `hooks.json`, cleans `[hooks.state]` trust
/// entries in `config.toml`, and deletes `<codex_config_dir>/ai-docker-hook.sh`.
pub fn uninstall_codex_hooks(codex_config_dir: &Path) -> Result<()> {
    let script_path = hook_script_path(codex_config_dir);
    if script_path.exists() {
        let _ = fs::remove_file(&script_path);
    }
    remove_hooks_json(
        &codex_hooks_json_path(codex_config_dir),
        CODEX_HOOK_CONTAINER_PATH,
    )?;
    let config_toml_path = codex_config_toml_path(codex_config_dir);
    if config_toml_path.is_file() {
        update_codex_config_toml_trust(&config_toml_path, &[])?;
    }
    Ok(())
}

/// Installs the zero-dependency OpenCode ES module plugin into `<opencode_config_dir>/plugins/ai-docker-hook.js`
/// without altering `opencode.json` or any sibling user plugins.
pub fn install_opencode_hooks(opencode_config_dir: &Path) -> Result<()> {
    let plugin_path = opencode_plugin_path(opencode_config_dir);
    if let Some(parent) = plugin_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }
    fs::create_dir_all(status_dir_path(opencode_config_dir))?;

    let tmp = plugin_path.with_extension("js.tmp");
    fs::write(&tmp, OPENCODE_PLUGIN_CONTENT)
        .with_context(|| format!("Failed to write {}", tmp.display()))?;
    fs::rename(&tmp, &plugin_path)?;
    Ok(())
}

/// Removes the ai-docker managed OpenCode plugin file while leaving user plugins and `opencode.json` intact.
pub fn uninstall_opencode_hooks(opencode_config_dir: &Path) -> Result<()> {
    let plugin_path = opencode_plugin_path(opencode_config_dir);
    if plugin_path.is_file() {
        fs::remove_file(&plugin_path)
            .with_context(|| format!("Failed to remove {}", plugin_path.display()))?;
    }
    Ok(())
}

/// Installs the Antigravity CLI hook script and merges the named `"ai-docker"` hook entry
/// into `<agy_config_dir>/config/hooks.json` (`/root/.gemini/config/hooks.json`), preserving
/// any existing user-defined top-level named hooks.
pub fn install_agy_hooks(agy_config_dir: &Path) -> Result<()> {
    write_hook_script(agy_config_dir)?;
    let hooks_path = agy_hooks_json_path(agy_config_dir);
    if let Some(parent) = hooks_path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create {}", parent.display()))?;
    }

    let mut root = load_settings_object(&hooks_path)?;
    let agy_entry = json!({
        "SessionStart": [
            {
                "type": "command",
                "command": format!("bash {AGY_HOOK_CONTAINER_PATH} SessionStart"),
                "timeout": 5
            }
        ],
        "PreInvocation": [
            {
                "type": "command",
                "command": format!("bash {AGY_HOOK_CONTAINER_PATH} PreInvocation"),
                "timeout": 5
            }
        ],
        "PreToolUse": [
            {
                "matcher": "*",
                "hooks": [
                    {
                        "type": "command",
                        "command": format!("bash {AGY_HOOK_CONTAINER_PATH} PreToolUse"),
                        "timeout": 5
                    }
                ]
            }
        ],
        "PostToolUse": [
            {
                "matcher": "*",
                "hooks": [
                    {
                        "type": "command",
                        "command": format!("bash {AGY_HOOK_CONTAINER_PATH} PostToolUse"),
                        "timeout": 5
                    }
                ]
            }
        ],
        "Stop": [
            {
                "type": "command",
                "command": format!("bash {AGY_HOOK_CONTAINER_PATH} Stop"),
                "timeout": 5
            }
        ]
    });
    root.insert("ai-docker".to_string(), agy_entry);
    write_settings_atomic(&hooks_path, &Value::Object(root))
}

/// Removes the ai-docker named hook from `<agy_config_dir>/config/hooks.json`
/// and deletes `<agy_config_dir>/ai-docker-hook.sh`, leaving sibling user hooks intact.
pub fn uninstall_agy_hooks(agy_config_dir: &Path) -> Result<()> {
    let script_path = hook_script_path(agy_config_dir);
    if script_path.exists() {
        let _ = fs::remove_file(&script_path);
    }
    let hooks_path = agy_hooks_json_path(agy_config_dir);
    if !hooks_path.is_file() {
        return Ok(());
    }
    let mut root = load_settings_object(&hooks_path)?;
    root.remove("ai-docker");
    write_settings_atomic(&hooks_path, &Value::Object(root))
}

fn is_managed_codex_trust_header(trimmed_line: &str) -> bool {
    trimmed_line.starts_with("[hooks.state.\"/root/.codex/hooks.json:")
        && trimmed_line.ends_with("\"]")
}

fn strip_managed_codex_trust_sections(content: &str) -> String {
    let mut kept_lines: Vec<&str> = Vec::new();
    let mut skipping = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            skipping = is_managed_codex_trust_header(trimmed);
            if skipping {
                while kept_lines.last().is_some_and(|l| l.trim().is_empty()) {
                    kept_lines.pop();
                }
                continue;
            }
        }
        if !skipping {
            kept_lines.push(line);
        }
    }

    let mut out = kept_lines.join("\n");
    while out.ends_with('\n') {
        out.pop();
    }
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn update_codex_config_toml_trust(
    toml_path: &Path,
    entries: &[(&'static str, usize, &'static str)],
) -> Result<()> {
    let existing = if toml_path.is_file() {
        fs::read_to_string(toml_path)
            .with_context(|| format!("Failed to read {}", toml_path.display()))?
    } else {
        String::new()
    };

    let mut cleaned = strip_managed_codex_trust_sections(&existing);
    if !entries.is_empty() {
        for &(snake_event, group_idx, hash) in entries {
            if !cleaned.is_empty() && !cleaned.ends_with("\n\n") {
                if !cleaned.ends_with('\n') {
                    cleaned.push('\n');
                }
                cleaned.push('\n');
            }
            cleaned.push_str(&format!(
                "[hooks.state.\"{CODEX_HOOK_FILE_PATH}:{snake_event}:{group_idx}:0\"]\ntrusted_hash = \"{hash}\"\n"
            ));
        }
    }

    let tmp = toml_path.with_extension("toml.tmp");
    fs::write(&tmp, cleaned)?;
    fs::rename(&tmp, toml_path)?;
    Ok(())
}

const CODEX_HOOK_FILE_PATH: &str = "/root/.codex/hooks.json";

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

fn is_managed_hook_entry(entry: &Value, container_script: &str) -> bool {
    if let Some(hooks) = entry.get("hooks").and_then(Value::as_array) {
        return hooks.iter().any(|h| {
            h.get("command")
                .and_then(Value::as_str)
                .map(|c| c.contains(container_script))
                .unwrap_or(false)
        });
    }
    false
}

fn load_settings_object(path: &Path) -> Result<Map<String, Value>> {
    if !path.is_file() {
        return Ok(Map::new());
    }
    let content =
        fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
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
        fs::write(
            &settings_path,
            serde_json::to_string_pretty(&initial).unwrap(),
        )
        .unwrap();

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

    #[test]
    fn install_and_uninstall_codex_hooks_preserve_hooks_json_and_config_toml() {
        let tmp = TempDir::new().unwrap();
        let codex_dir = tmp.path();
        let hooks_path = codex_hooks_json_path(codex_dir);
        let toml_path = codex_config_toml_path(codex_dir);

        let initial_hooks = json!({
            "hooks": {
                "Stop": [
                    {
                        "hooks": [{ "type": "command", "command": "/usr/local/bin/user-stop-hook" }]
                    }
                ]
            }
        });
        fs::write(
            &hooks_path,
            serde_json::to_string_pretty(&initial_hooks).unwrap(),
        )
        .unwrap();
        fs::write(
            &toml_path,
            "model = \"gpt-6.3-astra\"\n\n[hooks.state.\"/workspace/repo/.codex/hooks.json:stop:0:0\"]\ntrusted_hash = \"sha256:customuserhash\"\n",
        )
        .unwrap();

        assert!(!codex_hooks_installed(codex_dir));
        install_codex_hooks(codex_dir).unwrap();
        assert!(codex_hooks_installed(codex_dir));
        assert!(hook_script_path(codex_dir).is_file());

        // Idempotent second install
        install_codex_hooks(codex_dir).unwrap();
        let parsed_hooks: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        let stop_arr = parsed_hooks["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop_arr.len(), 2);
        assert_eq!(
            stop_arr[0]["hooks"][0]["command"],
            "/usr/local/bin/user-stop-hook"
        );
        assert!(stop_arr[1]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .contains(CODEX_HOOK_CONTAINER_PATH));
        assert_eq!(
            parsed_hooks["hooks"]["SessionEnd"][0]["hooks"][0]["timeout"],
            3
        );
        assert_eq!(
            parsed_hooks["hooks"]["Interrupt"][0]["hooks"][0]["timeout"],
            3
        );

        // config.toml preserves existing keys + user trust AND registers indexed ai-docker trust hash
        let toml_after = fs::read_to_string(&toml_path).unwrap();
        assert!(toml_after.contains("model = \"gpt-6.3-astra\""));
        assert!(toml_after.contains("/workspace/repo/.codex/hooks.json:stop:0:0"));
        assert!(toml_after.contains("[hooks.state.\"/root/.codex/hooks.json:stop:1:0\"]"));
        assert!(
            toml_after.contains("[hooks.state.\"/root/.codex/hooks.json:permission_request:0:0\"]")
        );

        // Uninstalling strips ai-docker entries cleanly while leaving user hooks & config intact
        uninstall_codex_hooks(codex_dir).unwrap();
        assert!(!codex_hooks_installed(codex_dir));
        assert!(!hook_script_path(codex_dir).exists());

        let hooks_after_uninstall: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        let stop_after = hooks_after_uninstall["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop_after.len(), 1);
        assert!(hooks_after_uninstall["hooks"]
            .get("PermissionRequest")
            .is_none());

        let toml_after_uninstall = fs::read_to_string(&toml_path).unwrap();
        assert!(toml_after_uninstall.contains("model = \"gpt-6.3-astra\""));
        assert!(toml_after_uninstall.contains("/workspace/repo/.codex/hooks.json:stop:0:0"));
        assert!(!toml_after_uninstall.contains("/root/.codex/hooks.json:"));
    }

    #[test]
    fn install_and_uninstall_opencode_hooks_preserve_existing_plugins() {
        let tmp = TempDir::new().unwrap();
        let oc_dir = tmp.path();
        let plugins_dir = oc_dir.join(OPENCODE_PLUGIN_DIR_NAME);
        fs::create_dir_all(&plugins_dir).unwrap();
        let user_plugin = plugins_dir.join("my-custom.js");
        fs::write(&user_plugin, "export const Custom = async () => ({});\n").unwrap();

        assert!(!opencode_hooks_installed(oc_dir));
        install_opencode_hooks(oc_dir).unwrap();
        assert!(opencode_hooks_installed(oc_dir));
        assert!(status_dir_path(oc_dir).is_dir());

        // Idempotent reinstall + preserves user plugin
        install_opencode_hooks(oc_dir).unwrap();
        assert!(user_plugin.is_file());
        let plugin_content = fs::read_to_string(opencode_plugin_path(oc_dir)).unwrap();
        assert!(plugin_content.contains("permission.asked"));
        assert!(plugin_content.contains("question.asked"));
        assert!(plugin_content.contains("session.idle"));

        uninstall_opencode_hooks(oc_dir).unwrap();
        assert!(!opencode_hooks_installed(oc_dir));
        assert!(!opencode_plugin_path(oc_dir).exists());
        assert!(user_plugin.is_file());
    }

    #[test]
    fn install_and_uninstall_agy_hooks_preserve_existing_named_hooks() {
        let tmp = TempDir::new().unwrap();
        let agy_dir = tmp.path();
        let hooks_path = agy_hooks_json_path(agy_dir);
        fs::create_dir_all(hooks_path.parent().unwrap()).unwrap();

        let initial = json!({
            "user-linter": {
                "PostToolUse": [
                    {
                        "matcher": "edit_file",
                        "hooks": [{ "type": "command", "command": "./lint.sh", "timeout": 10 }]
                    }
                ]
            }
        });
        fs::write(&hooks_path, serde_json::to_string_pretty(&initial).unwrap()).unwrap();

        assert!(!agy_hooks_installed(agy_dir));
        install_agy_hooks(agy_dir).unwrap();
        assert!(agy_hooks_installed(agy_dir));
        assert!(hook_script_path(agy_dir).is_file());

        // Idempotent reinstall + preserves user named hook + exact flat vs matcher-grouped structure
        install_agy_hooks(agy_dir).unwrap();
        let parsed: Value =
            serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        assert!(parsed.get("user-linter").is_some());
        let managed = parsed.get("ai-docker").unwrap();
        assert!(managed["SessionStart"].as_array().unwrap()[0]
            .get("command")
            .is_some());
        assert!(managed["Stop"].as_array().unwrap()[0]
            .get("command")
            .is_some());
        assert_eq!(managed["PreToolUse"][0]["matcher"], "*");
        assert!(managed["PreToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .contains(AGY_HOOK_CONTAINER_PATH));

        uninstall_agy_hooks(agy_dir).unwrap();
        assert!(!agy_hooks_installed(agy_dir));
        assert!(!hook_script_path(agy_dir).exists());
        let after: Value = serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
        assert!(after.get("ai-docker").is_none());
        assert!(after.get("user-linter").is_some());
    }
}
