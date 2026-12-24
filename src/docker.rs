use crate::config::{
    normalize_extra_mounts, resolve_path, ExtraMount, ProfilePaths, ProfileStore, SessionStartMode,
};
use anyhow::{bail, Context, Result};
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

pub const CODEX_IMAGE_NAME: &str = "my-codex-image";
pub const ANTIGRAVITY_IMAGE_NAME: &str = "my-antigravity-image";
pub const CLAUDE_IMAGE_NAME: &str = "my-claude-image";
pub const OPENCODE_IMAGE_NAME: &str = "my-opencode-image";

pub const LABEL_MANAGED: &str = "ai-docker.managed";
pub const LABEL_TOOL: &str = "ai-docker.tool";
pub const LABEL_PROFILE: &str = "ai-docker.profile";
pub const LABEL_WORKSPACE: &str = "ai-docker.workspace";
pub const LABEL_WORKSPACE_NAME: &str = "ai-docker.workspace-name";
pub const LABEL_SESSION_ID: &str = "ai-docker.session-id";
pub const LABEL_SSH: &str = "ai-docker.ssh";
pub const LABEL_EXTRA_MOUNTS: &str = "ai-docker.extra-mounts";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Tool {
    Claude,
    ClaudeAuto,
    ClaudeDangerous,
    Antigravity,
    Codex,
    OpenCode,
}

impl Tool {
    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" => Some(Self::Claude),
            "claude-auto" | "claude_auto" => Some(Self::ClaudeAuto),
            "claude-dangerous" | "claude_dangerous" => Some(Self::ClaudeDangerous),
            "antigravity" | "agy" => Some(Self::Antigravity),
            "codex" => Some(Self::Codex),
            "opencode" => Some(Self::OpenCode),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::ClaudeAuto => "claude-auto",
            Self::ClaudeDangerous => "claude-dangerous",
            Self::Antigravity => "antigravity",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
        }
    }

    pub fn ai_name(self) -> &'static str {
        match self {
            Self::Claude | Self::ClaudeAuto | Self::ClaudeDangerous => "claude",
            Self::Antigravity => "antigravity",
            Self::Codex => "codex",
            Self::OpenCode => "opencode",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code (Standard)",
            Self::ClaudeAuto => "Claude Code (Auto Mode)",
            Self::ClaudeDangerous => "Claude Code (Dangerous Mode)",
            Self::Antigravity => "Antigravity CLI",
            Self::Codex => "OpenAI Codex",
            Self::OpenCode => "OpenCode",
        }
    }

    pub fn image_name(self) -> &'static str {
        match self {
            Self::Claude | Self::ClaudeAuto | Self::ClaudeDangerous => CLAUDE_IMAGE_NAME,
            Self::Antigravity => ANTIGRAVITY_IMAGE_NAME,
            Self::Codex => CODEX_IMAGE_NAME,
            Self::OpenCode => OPENCODE_IMAGE_NAME,
        }
    }

    pub fn dockerfile_name(self) -> &'static str {
        match self {
            Self::Claude | Self::ClaudeAuto | Self::ClaudeDangerous => "Dockerfile.claude",
            Self::Antigravity => "Dockerfile.antigravity",
            Self::Codex => "Dockerfile.codex",
            Self::OpenCode => "Dockerfile.opencode",
        }
    }

    #[cfg(test)]
    pub fn default_ai_command(
        self,
        resume_session_id: Option<&str>,
        start_mode: SessionStartMode,
    ) -> String {
        self.default_ai_command_with_extra_dirs(resume_session_id, start_mode, &[])
    }

    pub fn default_ai_command_with_extra_dirs(
        self,
        resume_session_id: Option<&str>,
        start_mode: SessionStartMode,
        extra_container_dirs: &[&str],
    ) -> String {
        let add_dirs = match self {
            Self::Claude | Self::ClaudeAuto | Self::ClaudeDangerous | Self::Antigravity => {
                let mut flags = String::new();
                for dir in extra_container_dirs {
                    let trimmed = dir.trim();
                    if !trimmed.is_empty() {
                        flags.push_str(" --add-dir ");
                        flags.push_str(&shell_quote_single(trimmed));
                    }
                }
                flags
            }
            Self::Codex => build_codex_writable_roots_flag(extra_container_dirs),
            Self::OpenCode => String::new(),
        };

        if let Some(sid) = resume_session_id.filter(|s| !s.trim().is_empty()) {
            let safe_sid = shell_quote_single(sid.trim());
            return match self {
                Self::Claude => format!("claude --resume {safe_sid}{add_dirs}"),
                Self::ClaudeAuto => {
                    format!("claude --permission-mode auto --resume {safe_sid}{add_dirs}")
                }
                Self::ClaudeDangerous => {
                    format!("claude --dangerously-skip-permissions --resume {safe_sid}{add_dirs}")
                }
                Self::Antigravity => format!("agy --conversation {safe_sid}{add_dirs}"),
                Self::Codex => {
                    format!("codex resume -s danger-full-access{add_dirs} {safe_sid}")
                }
                Self::OpenCode => format!("opencode -s {safe_sid}"),
            };
        }

        match (self, start_mode) {
            (Self::Claude, SessionStartMode::New) => format!("claude{add_dirs}"),
            (Self::ClaudeAuto, SessionStartMode::New) => {
                format!("claude --permission-mode auto{add_dirs}")
            }
            (Self::ClaudeDangerous, SessionStartMode::New) => {
                format!("claude --dangerously-skip-permissions{add_dirs}")
            }
            (Self::Antigravity, SessionStartMode::New) => format!("agy{add_dirs}"),
            (Self::Codex, SessionStartMode::New) => {
                format!("codex -s danger-full-access{add_dirs}")
            }
            (Self::OpenCode, SessionStartMode::New) => "opencode".to_string(),

            (Self::Claude, SessionStartMode::ContinueRecent) => {
                format!("claude --continue{add_dirs} || claude{add_dirs}")
            }
            (Self::ClaudeAuto, SessionStartMode::ContinueRecent) => {
                format!(
                    "claude --permission-mode auto --continue{add_dirs} || claude --permission-mode auto{add_dirs}"
                )
            }
            (Self::ClaudeDangerous, SessionStartMode::ContinueRecent) => {
                format!(
                    "claude --dangerously-skip-permissions --continue{add_dirs} || claude --dangerously-skip-permissions{add_dirs}"
                )
            }
            (Self::Antigravity, SessionStartMode::ContinueRecent) => format!("agy{add_dirs}"),
            (Self::Codex, SessionStartMode::ContinueRecent) => {
                format!(
                    "codex resume --last -s danger-full-access{add_dirs} || codex -s danger-full-access{add_dirs}"
                )
            }
            (Self::OpenCode, SessionStartMode::ContinueRecent) => {
                "opencode -c || opencode".to_string()
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageStatus {
    pub built: bool,
    pub created_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImageStatuses {
    pub claude: ImageStatus,
    pub antigravity: ImageStatus,
    pub codex: ImageStatus,
    pub opencode: ImageStatus,
}

impl ImageStatuses {
    pub fn for_tool(&self, tool: Tool) -> &ImageStatus {
        match tool {
            Tool::Claude | Tool::ClaudeAuto | Tool::ClaudeDangerous => &self.claude,
            Tool::Antigravity => &self.antigravity,
            Tool::Codex => &self.codex,
            Tool::OpenCode => &self.opencode,
        }
    }

    fn slot_for_repo_mut(&mut self, repo: &str) -> Option<&mut ImageStatus> {
        if repo == CLAUDE_IMAGE_NAME {
            Some(&mut self.claude)
        } else if repo == ANTIGRAVITY_IMAGE_NAME {
            Some(&mut self.antigravity)
        } else if repo == CODEX_IMAGE_NAME {
            Some(&mut self.codex)
        } else if repo == OPENCODE_IMAGE_NAME {
            Some(&mut self.opencode)
        } else {
            None
        }
    }
}

/// An extra host directory paired with its resolved container mount path (e.g. `/workspace/shared-lib`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerExtraMount {
    pub host_path: PathBuf,
    pub container_path: String,
    #[serde(default)]
    pub read_only: bool,
}

impl ContainerExtraMount {
    pub fn to_extra_mount(&self) -> ExtraMount {
        ExtraMount {
            host_path: self.host_path.clone(),
            read_only: self.read_only,
        }
    }
}

fn sanitize_mount_segment(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == '\0' {
                '-'
            } else {
                c
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        None
    } else {
        Some(cleaned)
    }
}

/// Resolves extra host directories into deterministic sibling container paths under `/workspace/<name>`.
/// Uses `<basename>` when unique and non-colliding with `primary_workspace_name`; falls back to
/// `unique_workspace_name` (and numeric suffixes if needed) on collisions.
pub fn resolve_extra_mounts(
    store: &ProfileStore,
    primary_workspace: &Path,
    primary_workspace_name: &str,
    mounts: &[ExtraMount],
) -> Vec<ContainerExtraMount> {
    let normalized = normalize_extra_mounts(primary_workspace, mounts);
    if normalized.is_empty() {
        return Vec::new();
    }

    let mut basename_counts: HashMap<String, usize> = HashMap::new();
    let basenames: Vec<Option<String>> = normalized
        .iter()
        .map(|m| {
            let b = m
                .host_path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(sanitize_mount_segment);
            if let Some(ref name) = b {
                *basename_counts.entry(name.clone()).or_insert(0) += 1;
            }
            b
        })
        .collect();

    let mut used: HashSet<String> = HashSet::new();
    if !primary_workspace_name.is_empty() {
        used.insert(primary_workspace_name.to_string());
    }

    let mut out = Vec::with_capacity(normalized.len());
    for (m, base_opt) in normalized.into_iter().zip(basenames) {
        let preferred = match base_opt {
            Some(ref base)
                if basename_counts.get(base).copied().unwrap_or(0) == 1 && !used.contains(base) =>
            {
                base.clone()
            }
            _ => sanitize_mount_segment(&store.unique_workspace_name(&m.host_path))
                .unwrap_or_else(|| "extra".to_string()),
        };

        let mut candidate = preferred.clone();
        let mut suffix = 2usize;
        while used.contains(&candidate) {
            candidate = format!("{preferred}-{suffix}");
            suffix += 1;
        }
        used.insert(candidate.clone());

        out.push(ContainerExtraMount {
            host_path: m.host_path,
            container_path: format!("/workspace/{candidate}"),
            read_only: m.read_only,
        });
    }
    out
}

/// Encodes resolved extra mounts as URL-safe unpadded base64 JSON so Docker `ps` label parsing
/// (which splits on `,` and `=`) never breaks even if host paths contain commas, spaces, or colons.
pub fn encode_extra_mounts_label(mounts: &[ContainerExtraMount]) -> Option<String> {
    if mounts.is_empty() {
        return None;
    }
    let json = serde_json::to_vec(mounts).ok()?;
    Some(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json))
}

/// Decodes `LABEL_EXTRA_MOUNTS` back into `Vec<ContainerExtraMount>`.
pub fn parse_extra_mounts_label(raw: &str) -> Vec<ContainerExtraMount> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(bytes) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(trimmed) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Builds a Codex CLI `-c 'sandbox_workspace_write.writable_roots=[...]'` flag.
/// Codex `resume --add-dir` fails during bootstrap with
/// `"Cannot confirm --add-dir in the current workspace before resuming."`,
/// whereas `-c sandbox_workspace_write.writable_roots=[...]` works across new, `--last`, and `resume`.
fn build_codex_writable_roots_flag(extra_container_dirs: &[&str]) -> String {
    let dirs: Vec<&str> = extra_container_dirs
        .iter()
        .map(|d| d.trim())
        .filter(|d| !d.is_empty())
        .collect();
    if dirs.is_empty() {
        return String::new();
    }
    let array_toml = serde_json::to_string(&dirs).unwrap_or_else(|_| "[]".to_string());
    let override_kv = format!("sandbox_workspace_write.writable_roots={array_toml}");
    format!(" -c {}", shell_quote_single(&override_kv))
}

/// Builds an `OPENCODE_CONFIG_CONTENT` JSON override granting `permission.external_directory`
/// access for each extra mounted directory (deep-merged by OpenCode on top of user `opencode.json`).
pub fn build_opencode_extra_dirs_config(extra_container_dirs: &[&str]) -> Option<String> {
    let mut rules = serde_json::Map::new();
    for dir in extra_container_dirs {
        let trimmed = dir.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        rules.insert(trimmed.to_string(), Value::String("allow".into()));
        rules.insert(format!("{trimmed}/*"), Value::String("allow".into()));
        rules.insert(format!("{trimmed}/**"), Value::String("allow".into()));
    }
    if rules.is_empty() {
        return None;
    }
    let payload = serde_json::json!({
        "permission": {
            "external_directory": rules,
        }
    });
    serde_json::to_string(&payload).ok()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunningContainer {
    pub id: String,
    pub name: String,
    pub image: String,
    pub status: String,
    pub tool: Option<String>,
    pub profile: Option<String>,
    pub workspace: Option<String>,
    pub workspace_name: Option<String>,
    pub session_id: Option<String>,
    pub ssh_enabled: Option<bool>,
    #[serde(default)]
    pub extra_mounts: Vec<ContainerExtraMount>,
}

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub tool: Tool,
    pub workspace: PathBuf,
    pub profile: String,
    pub resume_session_id: Option<String>,
    pub start_mode: SessionStartMode,
    pub ssh_agent_enabled: bool,
    pub container_workspace_name: Option<String>,
    pub extra_mounts: Vec<ExtraMount>,
}

pub fn docker_available() -> bool {
    Command::new("docker")
        .arg("version")
        .arg("--format")
        .arg("{{.Server.Version}}")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn check_image_statuses() -> ImageStatuses {
    let Ok(output) = Command::new("docker")
        .args([
            "images",
            "--format",
            "{{.Repository}}\t{{.Tag}}\t{{.CreatedAt}}",
        ])
        .output()
    else {
        return ImageStatuses::default();
    };
    if !output.status.success() {
        return ImageStatuses::default();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_docker_images_output(&stdout)
}

/// Parses Docker CLI `CreatedAt` values like `"2026-12-14 12:42:41 +0100 CET"` or RFC 3339 strings.
pub fn parse_docker_created_at(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    let mut parts = trimmed.split_whitespace();
    if let (Some(date), Some(time), Some(offset)) = (parts.next(), parts.next(), parts.next()) {
        let prefix = format!("{date} {time} {offset}");
        if let Ok(dt) = DateTime::parse_from_str(&prefix, "%Y-%m-%d %H:%M:%S %z") {
            return Some(dt.with_timezone(&Utc));
        }
    }
    None
}

pub fn parse_docker_images_output(stdout: &str) -> ImageStatuses {
    let mut statuses = ImageStatuses::default();
    let mut saw_latest: [bool; 4] = [false; 4];

    for line in stdout.lines() {
        let mut fields = line.splitn(3, '\t');
        let repo = fields.next().unwrap_or("").trim();
        let tag = fields.next().unwrap_or("").trim();
        let created_raw = fields.next().unwrap_or("");

        let slot_idx = if repo == CLAUDE_IMAGE_NAME {
            0
        } else if repo == ANTIGRAVITY_IMAGE_NAME {
            1
        } else if repo == CODEX_IMAGE_NAME {
            2
        } else if repo == OPENCODE_IMAGE_NAME {
            3
        } else {
            continue;
        };

        // Skip dangling `<none>` tags if a valid tag exists or wait for tagged rows
        if tag == "<none>" {
            continue;
        }

        let Some(slot) = statuses.slot_for_repo_mut(repo) else {
            continue;
        };
        let parsed_ts = parse_docker_created_at(created_raw);
        let is_latest = tag == "latest" || tag.is_empty();

        slot.built = true;
        if is_latest {
            if !saw_latest[slot_idx] {
                slot.created_at = parsed_ts;
                saw_latest[slot_idx] = true;
            } else if let (Some(prev), Some(next)) = (slot.created_at, parsed_ts) {
                slot.created_at = Some(prev.max(next));
            } else if slot.created_at.is_none() {
                slot.created_at = parsed_ts;
            }
        } else if !saw_latest[slot_idx] {
            slot.created_at = match (slot.created_at, parsed_ts) {
                (Some(prev), Some(next)) => Some(prev.max(next)),
                (None, next) => next,
                (prev, None) => prev,
            };
        }
    }
    statuses
}

pub fn list_running_containers() -> Vec<RunningContainer> {
    let Ok(output) = Command::new("docker")
        .args(["ps", "--format", "{{json .}}"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut containers = Vec::new();
    let mut unlabeled_ids = Vec::new();

    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        let id = val
            .get("ID")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let name = val
            .get("Names")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let image = val
            .get("Image")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let status = val
            .get("Status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let labels_raw = val
            .get("Labels")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let labels = parse_docker_labels(labels_raw);

        let is_managed = labels.get(LABEL_MANAGED).map(String::as_str) == Some("true");
        let is_known_image = is_project_image(&image);
        if !is_managed && !is_known_image {
            continue;
        }

        let tool = labels
            .get(LABEL_TOOL)
            .cloned()
            .or_else(|| infer_tool_from_image(&image).map(str::to_string));
        let profile = labels.get(LABEL_PROFILE).cloned();
        let workspace = labels.get(LABEL_WORKSPACE).cloned();
        let workspace_name = labels.get(LABEL_WORKSPACE_NAME).cloned();
        let session_id = labels.get(LABEL_SESSION_ID).cloned();
        let ssh_enabled = labels.get(LABEL_SSH).and_then(|v| match v.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        });
        let extra_mounts = labels
            .get(LABEL_EXTRA_MOUNTS)
            .map(|raw| parse_extra_mounts_label(raw))
            .unwrap_or_default();

        if workspace.is_none() || profile.is_none() || ssh_enabled.is_none() {
            unlabeled_ids.push(id.clone());
        }

        containers.push(RunningContainer {
            id,
            name,
            image,
            status,
            tool,
            profile,
            workspace,
            workspace_name,
            session_id,
            ssh_enabled,
            extra_mounts,
        });
    }

    // Enrich legacy containers (launched via shell_flavour without labels) using a single docker inspect call.
    if !unlabeled_ids.is_empty() {
        enrich_legacy_containers(&mut containers, &unlabeled_ids);
    }

    containers
}

fn enrich_legacy_containers(containers: &mut [RunningContainer], ids: &[String]) {
    let mut cmd = Command::new("docker");
    cmd.arg("inspect");
    for id in ids {
        cmd.arg(id);
    }
    let Ok(output) = cmd.output() else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let Ok(items) = serde_json::from_slice::<Vec<Value>>(&output.stdout) else {
        return;
    };

    for item in items {
        let full_id = item.get("Id").and_then(Value::as_str).unwrap_or_default();
        let Some(target) = containers
            .iter_mut()
            .find(|c| !c.id.is_empty() && full_id.starts_with(&c.id))
        else {
            continue;
        };

        // Inspect env for AI_DOCKER_PROFILE / TMUX_SESSION / SSH_AUTH_SOCK
        let mut has_ssh_env = false;
        if let Some(envs) = item.pointer("/Config/Env").and_then(Value::as_array) {
            for e in envs.iter().filter_map(Value::as_str) {
                if target.profile.is_none() {
                    if let Some(val) = e.strip_prefix("AI_DOCKER_PROFILE=") {
                        if !val.is_empty() {
                            target.profile = Some(val.to_string());
                        }
                    }
                }
                if target.workspace_name.is_none() {
                    if let Some(val) = e.strip_prefix("TMUX_SESSION=") {
                        if !val.is_empty() {
                            target.workspace_name = Some(val.to_string());
                        }
                    }
                }
                if e.strip_prefix("SSH_AUTH_SOCK=")
                    .is_some_and(|val| !val.is_empty())
                {
                    has_ssh_env = true;
                }
            }
        }

        // Inspect mounts for /workspace/<name>, extra mounts, and host SSH agent socket
        let working_dir = item
            .pointer("/Config/WorkingDir")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let expected_primary_dst = target
            .workspace_name
            .as_deref()
            .filter(|w| !w.is_empty())
            .map(|w| format!("/workspace/{w}"))
            .or_else(|| {
                working_dir
                    .starts_with("/workspace/")
                    .then(|| working_dir.trim_end_matches('/').to_string())
            });

        let mut has_ssh_mount = false;
        let mut discovered_primary_dst: Option<String> = expected_primary_dst.clone();
        let mut workspace_mounts: Vec<(String, String, bool)> = Vec::new();
        if let Some(mounts) = item.get("Mounts").and_then(Value::as_array) {
            for m in mounts {
                let dst = m
                    .get("Destination")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim_end_matches('/');
                let src = m.get("Source").and_then(Value::as_str).unwrap_or_default();
                let read_only = m.get("RW").and_then(Value::as_bool) == Some(false);
                if dst == "/run/host-services/ssh-auth.sock" {
                    has_ssh_mount = true;
                }
                if let Some(ws_name) = dst.strip_prefix("/workspace/") {
                    if !ws_name.is_empty() && !src.is_empty() {
                        workspace_mounts.push((dst.to_string(), src.to_string(), read_only));
                        let is_primary = match &discovered_primary_dst {
                            Some(exp) => exp == dst,
                            None => true,
                        };
                        if is_primary {
                            discovered_primary_dst = Some(dst.to_string());
                            if target.workspace.is_none() {
                                target.workspace = Some(src.to_string());
                            }
                            if target.workspace_name.is_none() {
                                target.workspace_name = Some(ws_name.to_string());
                            }
                        }
                    }
                }
            }
        }
        if target.extra_mounts.is_empty() {
            for (dst, src, read_only) in workspace_mounts {
                if discovered_primary_dst.as_deref() == Some(dst.as_str()) {
                    continue;
                }
                target.extra_mounts.push(ContainerExtraMount {
                    host_path: PathBuf::from(src),
                    container_path: dst,
                    read_only,
                });
            }
        }
        if target.ssh_enabled.is_none() {
            target.ssh_enabled = Some(has_ssh_env || has_ssh_mount);
        }
    }
}

pub fn build_docker_run_args(
    opts: &LaunchOptions,
    paths: &ProfilePaths,
    workspace_name: &str,
    tz_value: &str,
    ssh_sock: Option<&str>,
    mount_localtime: bool,
    resolved_extra_mounts: &[ContainerExtraMount],
) -> Vec<String> {
    let mut args: Vec<String> = vec!["run".into(), "--rm".into(), "-it".into()];

    // Structured labels for external session/container tracking
    args.push("--label".into());
    args.push(format!("{LABEL_MANAGED}=true"));
    args.push("--label".into());
    args.push(format!("{LABEL_TOOL}={}", opts.tool.id()));
    args.push("--label".into());
    args.push(format!("{LABEL_PROFILE}={}", opts.profile));
    args.push("--label".into());
    args.push(format!(
        "{LABEL_WORKSPACE}={}",
        opts.workspace.to_string_lossy()
    ));
    args.push("--label".into());
    args.push(format!("{LABEL_WORKSPACE_NAME}={workspace_name}"));
    if let Some(sid) = opts.resume_session_id.as_deref().filter(|s| !s.is_empty()) {
        args.push("--label".into());
        args.push(format!("{LABEL_SESSION_ID}={sid}"));
    }
    args.push("--label".into());
    args.push(format!("{LABEL_SSH}={}", opts.ssh_agent_enabled));
    if let Some(encoded_mounts) = encode_extra_mounts_label(resolved_extra_mounts) {
        args.push("--label".into());
        args.push(format!("{LABEL_EXTRA_MOUNTS}={encoded_mounts}"));
    }

    let env_file = match opts.tool {
        Tool::Claude | Tool::ClaudeAuto | Tool::ClaudeDangerous => {
            paths.claude_config.join("docker-env.env")
        }
        Tool::Antigravity => paths.antigravity_config.join("docker-env.env"),
        Tool::Codex => paths.codex_config.join("docker-env.env"),
        Tool::OpenCode => paths.opencode_dir.join("docker-env.env"),
    };
    args.push("--env-file".into());
    args.push(env_file.to_string_lossy().into_owned());

    args.push("--entrypoint".into());
    args.push("/bin/bash".into());

    if mount_localtime {
        args.push("-v".into());
        args.push("/etc/localtime:/etc/localtime:ro".into());
    }

    if opts.ssh_agent_enabled {
        if let Some(sock) = ssh_sock.filter(|s| !s.is_empty()) {
            args.push("-v".into());
            args.push(format!("{sock}:{sock}"));
            args.push("-e".into());
            args.push(format!("SSH_AUTH_SOCK={sock}"));
        }
    }

    // Tool-specific config mounts
    let container_config_dir = match opts.tool {
        Tool::Claude | Tool::ClaudeAuto | Tool::ClaudeDangerous => {
            args.push("-v".into());
            args.push(format!("{}:/root/.claude", paths.claude_config.display()));
            "/root/.claude"
        }
        Tool::Antigravity => {
            args.push("-v".into());
            args.push(format!(
                "{}:/root/.gemini",
                paths.antigravity_config.display()
            ));
            "/root/.gemini"
        }
        Tool::Codex => {
            args.push("-v".into());
            args.push(format!("{}:/root/.codex", paths.codex_config.display()));
            "/root/.codex"
        }
        Tool::OpenCode => {
            args.push("-v".into());
            args.push(format!("{}:/root/.local", paths.opencode_local.display()));
            args.push("-v".into());
            args.push(format!(
                "{}:/root/.config/opencode",
                paths.opencode_config.display()
            ));
            "/root/.config/opencode"
        }
    };

    // Shared GitHub CLI config mount
    args.push("-v".into());
    args.push(format!("{}:/root/.config/gh", paths.gh_config.display()));

    // Workspace mount & working dir
    let container_workspace = format!("/workspace/{workspace_name}");
    args.push("-v".into());
    args.push(format!(
        "{}:{container_workspace}",
        opts.workspace.display()
    ));
    args.push("-w".into());
    args.push(container_workspace);

    // Extra sibling directory mounts under /workspace/<name>
    for mount in resolved_extra_mounts {
        args.push("-v".into());
        if mount.read_only {
            args.push(format!(
                "{}:{}:ro",
                mount.host_path.display(),
                mount.container_path
            ));
        } else {
            args.push(format!(
                "{}:{}",
                mount.host_path.display(),
                mount.container_path
            ));
        }
    }

    let term = env::var("TERM").unwrap_or_else(|_| "xterm-256color".to_string());
    let extra_container_dirs: Vec<&str> = resolved_extra_mounts
        .iter()
        .map(|m| m.container_path.as_str())
        .collect();
    let ai_cmd = opts.tool.default_ai_command_with_extra_dirs(
        opts.resume_session_id.as_deref(),
        opts.start_mode,
        &extra_container_dirs,
    );

    args.push("-e".into());
    args.push(format!("TZ={tz_value}"));
    args.push("-e".into());
    args.push(format!("TERM={term}"));
    args.push("-e".into());
    args.push(format!("TMUX_SESSION={workspace_name}"));
    args.push("-e".into());
    args.push(format!("AI_DOCKER_PROFILE={}", opts.profile));
    args.push("-e".into());
    args.push(format!("AI_NAME={}", opts.tool.ai_name()));
    args.push("-e".into());
    args.push(format!("AI_COMMAND={ai_cmd}"));
    if !extra_container_dirs.is_empty() {
        args.push("-e".into());
        args.push(format!(
            "AI_DOCKER_EXTRA_MOUNTS={}",
            extra_container_dirs.join(":")
        ));
    }

    if matches!(
        opts.tool,
        Tool::Claude | Tool::ClaudeAuto | Tool::ClaudeDangerous
    ) {
        args.push("-e".into());
        args.push("CLAUDE_CONFIG_DIR=/root/.claude".into());
    }

    if opts.tool == Tool::OpenCode {
        args.push("-e".into());
        args.push("PATH=/usr/local/bin:/usr/local/sbin:/usr/sbin:/usr/bin:/sbin:/bin".into());
        if let Some(cfg_json) = build_opencode_extra_dirs_config(&extra_container_dirs) {
            args.push("-e".into());
            args.push(format!("OPENCODE_CONFIG_CONTENT={cfg_json}"));
        }
    }

    args.push(opts.tool.image_name().to_string());
    args.push("-lc".into());
    args.push(format!(
        "if [ -f \"{container_config_dir}/.gitconfig\" ]; then ln -sf \"{container_config_dir}/.gitconfig\" /root/.gitconfig; fi; \
         if [ -f \"{container_config_dir}/.gitconfig_xdg\" ]; then mkdir -p /root/.config/git && ln -sf \"{container_config_dir}/.gitconfig_xdg\" /root/.config/git/config; fi; \
         start-tmux-layout"
    ));

    args
}

fn prepare_launch_args(
    store: &ProfileStore,
    opts: &LaunchOptions,
    detached_size: Option<(u16, u16)>,
) -> Result<(PathBuf, Vec<String>)> {
    let resolved_ws = resolve_path(&opts.workspace);
    if !resolved_ws.is_dir() {
        bail!(
            "Workspace directory does not exist: {}",
            resolved_ws.display()
        );
    }

    let paths = store.ensure_profile_dirs(&opts.profile)?;
    store.update_recents(&opts.profile, &resolved_ws)?;
    store.set_project_last_tool(&resolved_ws, opts.tool.id())?;

    let git_sync_dir = match opts.tool {
        Tool::Claude | Tool::ClaudeAuto | Tool::ClaudeDangerous => &paths.claude_config,
        Tool::Antigravity => &paths.antigravity_config,
        Tool::Codex => &paths.codex_config,
        Tool::OpenCode => &paths.opencode_config,
    };
    store.sync_gitconfig(git_sync_dir);
    store.sync_ghconfig(&paths.gh_config);

    let workspace_name = opts
        .container_workspace_name
        .as_deref()
        .filter(|s| {
            !s.is_empty() && *s != "." && *s != ".." && !s.contains('/') && !s.contains('\\')
        })
        .map(str::to_string)
        .unwrap_or_else(|| store.unique_workspace_name(&resolved_ws));
    let tz_value = detect_timezone();
    let ssh_sock = if opts.ssh_agent_enabled {
        Some(detect_ssh_auth_sock())
    } else {
        None
    };
    let mount_localtime = cfg!(target_os = "linux") && Path::new("/etc/localtime").exists();

    let existing_extra_mounts: Vec<ExtraMount> = opts
        .extra_mounts
        .iter()
        .filter(|m| resolve_path(&m.host_path).is_dir())
        .cloned()
        .collect();
    let resolved_extra_mounts =
        resolve_extra_mounts(store, &resolved_ws, &workspace_name, &existing_extra_mounts);

    let resolved_opts = LaunchOptions {
        workspace: resolved_ws.clone(),
        extra_mounts: existing_extra_mounts,
        ..opts.clone()
    };

    let mut args = build_docker_run_args(
        &resolved_opts,
        &paths,
        &workspace_name,
        &tz_value,
        ssh_sock.as_deref(),
        mount_localtime,
        &resolved_extra_mounts,
    );
    if let Some((rows, cols)) = detached_size {
        // Insert "-d" right after "run" so the container stays alive in the background
        // and we can attach via an embedded PTY without stopping PID 1 on detach.
        args.insert(1, "-d".into());
        // Pass AI_DOCKER_DETACHED=1 before image name so start-tmux-layout attaches PID 1 with `-f ignore-size`.
        let img_idx = args.len().saturating_sub(3);
        args.insert(img_idx, "-e".into());
        args.insert(img_idx + 1, "AI_DOCKER_DETACHED=1".into());
        // Prepend `stty rows R cols C` to PID 1's `-lc` command so `start-tmux-layout`
        // boots Claude/Codex at the real PTY viewport dimensions instead of Docker's 80x24 default.
        if let Some(script) = args.last_mut() {
            *script = format!(
                "stty rows {} cols {} 2>/dev/null || true; {}",
                rows.max(4),
                cols.max(20),
                script
            );
        }
    }

    Ok((resolved_ws, args))
}

pub fn launch_tool(
    store: &ProfileStore,
    opts: &LaunchOptions,
    dry_run: bool,
) -> Result<ExitStatus> {
    let (resolved_ws, args) = prepare_launch_args(store, opts, None)?;

    if dry_run {
        println!("docker {}", args.join(" "));
        return Ok(ExitStatus::default());
    }

    set_terminal_title(opts.tool.ai_name(), &resolved_ws);

    let status = Command::new("docker")
        .args(&args)
        .status()
        .context("Failed to execute `docker run`")?;
    Ok(status)
}

/// Launches the AI container detached (`docker run -d --rm -it ...`) with PID 1 initialized
/// to `(rows, cols)`, and returns its container ID.
pub fn launch_tool_detached(
    store: &ProfileStore,
    opts: &LaunchOptions,
    rows: u16,
    cols: u16,
) -> Result<String> {
    let (_resolved_ws, args) = prepare_launch_args(store, opts, Some((rows, cols)))?;
    let output = Command::new("docker")
        .args(&args)
        .output()
        .context("Failed to execute detached `docker run`")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        bail!("docker run -d failed: {msg}");
    }
    let cid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if cid.is_empty() {
        bail!("docker run -d succeeded but returned no container ID");
    }
    Ok(cid.chars().take(12).collect())
}

/// Builds `docker exec -it ...` args suitable for spawning inside a PTY.
/// Applies `stty rows R cols C` synchronously before `exec tmux -u attach` so `tmux` reads
/// the exact viewport size on frame 0 without racing Docker's async `/exec/<id>/resize` call,
/// and passes UTF-8 locale + `tmux -u` so tmux emits UTF-8 box-drawing instead of VT100 ACS.
pub fn build_attach_pty_args(
    container_id: &str,
    tmux_session: Option<&str>,
    rows: u16,
    cols: u16,
) -> Vec<String> {
    let rows = rows.max(4);
    let cols = cols.max(20);
    let attach_cmd = match tmux_session.filter(|s| !s.trim().is_empty()) {
        Some(sess) => format!("exec tmux -u attach -t {}", shell_quote_single(sess.trim())),
        None => "exec tmux -u attach".to_string(),
    };
    let script = format!(
        "for i in $(seq 1 50); do tmux ls >/dev/null 2>&1 && break; sleep 0.1; done; \
         stty rows {rows} cols {cols} 2>/dev/null || true; \
         tmux set-option -g window-size latest >/dev/null 2>&1 || true; \
         tmux set-option -g aggressive-resize on >/dev/null 2>&1 || true; \
         tmux set-option -g mouse on >/dev/null 2>&1 || true; \
         tmux set-option -s set-clipboard on >/dev/null 2>&1 || tmux set-option -g set-clipboard on >/dev/null 2>&1 || true; \
         tmux set-option -g allow-passthrough on >/dev/null 2>&1 || true; \
         tmux show-options -sv terminal-features 2>/dev/null | grep -qF 'xterm*:clipboard' || tmux set-option -sa terminal-features ',xterm*:clipboard' >/dev/null 2>&1 || true; \
         tmux show-options -sv terminal-overrides 2>/dev/null | grep -qF 'Ms=' || tmux set-option -sa terminal-overrides ',xterm*:Ms=\\E]52;%p1%s;%p2%s\\007' >/dev/null 2>&1 || true; \
         tmux set-option -g history-limit 50000 >/dev/null 2>&1 || true; \
         _fix_tmux_size() {{ \
           for c in $(tmux list-clients -F '#{{client_pid}}:#{{client_tty}}' 2>/dev/null); do \
             case \"$c\" in 1:*) tmux refresh-client -t \"${{c#1:}}\" -f ignore-size >/dev/null 2>&1 || true ;; esac; \
           done; \
           for w in $(tmux list-windows -a -F '#{{window_id}}' 2>/dev/null); do \
             tmux resize-window -A -t \"$w\" >/dev/null 2>&1 || true; \
           done; \
           tmux refresh-client >/dev/null 2>&1 || true; \
         }}; \
         _fix_tmux_size; \
         (for d in 0.2 0.6 1.5; do sleep \"$d\"; stty rows {rows} cols {cols} 2>/dev/null || true; _fix_tmux_size; done) >/dev/null 2>&1 & \
         if tmux ls >/dev/null 2>&1; then {attach_cmd}; else exec /bin/bash -l; fi"
    );
    vec![
        "exec".into(),
        "-it".into(),
        "-e".into(),
        "TERM=xterm-256color".into(),
        "-e".into(),
        "COLORTERM=truecolor".into(),
        "-e".into(),
        "LANG=C.UTF-8".into(),
        "-e".into(),
        "LC_ALL=C.UTF-8".into(),
        container_id.into(),
        "/bin/bash".into(),
        "-lc".into(),
        script,
    ]
}

pub fn attach_container_tmux(container_id: &str, tmux_session: Option<&str>) -> Result<ExitStatus> {
    let mut cmd = Command::new("docker");
    cmd.args(["exec", "-it", container_id, "tmux", "attach"]);
    if let Some(sess) = tmux_session.filter(|s| !s.is_empty()) {
        cmd.args(["-t", sess]);
    }
    cmd.status()
        .with_context(|| format!("Failed to attach to container {container_id}"))
}

pub fn stop_container(container_id: &str) -> Result<()> {
    let output = Command::new("docker")
        .args(["stop", container_id])
        .output()
        .with_context(|| format!("Failed to stop container {container_id}"))?;
    if !output.status.success() {
        bail!(
            "docker stop failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

pub const BUILDABLE_TOOLS: [Tool; 4] =
    [Tool::Claude, Tool::Antigravity, Tool::Codex, Tool::OpenCode];

pub fn is_valid_repo_dir(dir: &Path) -> bool {
    dir.is_dir() && dir.join(Tool::Claude.dockerfile_name()).is_file()
}

/// Resolves the repository root containing `Dockerfile.<tool>` in priority order:
/// 1. Explicit `--repo-dir`
/// 2. `AI_DOCKER_REPO_DIR` environment variable
/// 3. Saved `~/.ai-docker-profiles/repo-dir`
/// 4. Ancestors of current working directory
/// 5. Ancestors of current executable
/// 6. Compile-time `CARGO_MANIFEST_DIR` and its ancestors (works after `cargo install --path .`)
pub fn resolve_repo_dir(store: &ProfileStore, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = explicit {
        if is_valid_repo_dir(dir) {
            return Some(resolve_path(dir));
        }
        return None;
    }

    if let Ok(env_dir) = env::var("AI_DOCKER_REPO_DIR") {
        let trimmed = env_dir.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if is_valid_repo_dir(&p) {
                return Some(resolve_path(&p));
            }
        }
    }

    if let Some(saved) = store.get_saved_repo_dir() {
        if is_valid_repo_dir(&saved) {
            return Some(resolve_path(&saved));
        }
    }

    if let Ok(cwd) = env::current_dir() {
        if let Some(found) = find_repo_in_ancestors(&cwd) {
            return Some(found);
        }
    }

    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            if let Some(found) = find_repo_in_ancestors(parent) {
                return Some(found);
            }
        }
    }

    if let Some(manifest_dir) = option_env!("CARGO_MANIFEST_DIR") {
        if let Some(found) = find_repo_in_ancestors(Path::new(manifest_dir)) {
            return Some(found);
        }
    }

    None
}

fn find_repo_in_ancestors(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if is_valid_repo_dir(dir) {
            return Some(resolve_path(dir));
        }
        cur = dir.parent();
    }
    None
}

pub fn build_command(repo_dir: &Path, tool: Tool, no_cache: bool) -> Result<Command> {
    let dockerfile = repo_dir.join(tool.dockerfile_name());
    if !dockerfile.is_file() {
        bail!("Dockerfile not found: {}", dockerfile.display());
    }
    let mut cmd = Command::new("docker");
    cmd.args(["build", "--pull"]);
    if no_cache {
        cmd.arg("--no-cache");
    }
    cmd.arg("-f")
        .arg(&dockerfile)
        .arg("-t")
        .arg(tool.image_name())
        .arg(repo_dir);
    Ok(cmd)
}

pub fn build_image(repo_dir: &Path, tool: Tool, no_cache: bool) -> Result<ExitStatus> {
    let mut cmd = build_command(repo_dir, tool, no_cache)?;
    cmd.status().context("Failed to run `docker build`")
}

fn is_project_image(image: &str) -> bool {
    let base = image.split(':').next().unwrap_or(image);
    matches!(
        base,
        CLAUDE_IMAGE_NAME | ANTIGRAVITY_IMAGE_NAME | CODEX_IMAGE_NAME | OPENCODE_IMAGE_NAME
    )
}

fn infer_tool_from_image(image: &str) -> Option<&'static str> {
    let base = image.split(':').next().unwrap_or(image);
    match base {
        CLAUDE_IMAGE_NAME => Some("claude"),
        ANTIGRAVITY_IMAGE_NAME => Some("antigravity"),
        CODEX_IMAGE_NAME => Some("codex"),
        OPENCODE_IMAGE_NAME => Some("opencode"),
        _ => None,
    }
}

fn parse_docker_labels(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split(',') {
        if let Some((k, v)) = pair.split_once('=') {
            if !k.trim().is_empty() {
                map.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    map
}

fn detect_ssh_auth_sock() -> String {
    if cfg!(target_os = "macos") {
        return "/run/host-services/ssh-auth.sock".to_string();
    }
    if Path::new("/run/host-services/ssh-auth.sock").exists() {
        return "/run/host-services/ssh-auth.sock".to_string();
    }
    if let Ok(sock) = env::var("SSH_AUTH_SOCK") {
        if !sock.is_empty() {
            return sock;
        }
    }
    "/run/host-services/ssh-auth.sock".to_string()
}

fn detect_timezone() -> String {
    if let Ok(tz) = env::var("TZ") {
        if !tz.trim().is_empty() {
            return tz.trim().to_string();
        }
    }
    if let Ok(content) = std::fs::read_to_string("/etc/timezone") {
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    if let Ok(target) = std::fs::read_link("/etc/localtime") {
        let s = target.to_string_lossy();
        if let Some((_, tz)) = s.split_once("zoneinfo/") {
            if !tz.is_empty() {
                return tz.to_string();
            }
        }
    }
    "UTC".to_string()
}

fn set_terminal_title(ai_name: &str, workspace: &Path) {
    if env::var("AI_DOCKER_TERM_TITLE_ENABLE").as_deref() == Ok("0") {
        return;
    }
    let dir_name = workspace
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace");
    let title = format!("{ai_name}+{dir_name}");
    let mut out = std::io::stdout();
    if env::var("ITERM_SESSION_ID").is_ok()
        || env::var("TERM_PROGRAM").as_deref() == Ok("iTerm.app")
    {
        let encoded = base64::engine::general_purpose::STANDARD.encode(title.as_bytes());
        let _ = write!(out, "\x1b]1337;SetUserVar=JOB_NAME={encoded}\x07");
    }
    let _ = write!(out, "\x1b]1;{title}\x07\x1b]0;{title}\x07");
    let _ = out.flush();
}

fn shell_quote_single(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn build_docker_run_args_includes_labels_resume_and_ssh() {
        let tmp = TempDir::new().unwrap();
        let store = ProfileStore::with_home(tmp.path().to_path_buf());
        let paths = store.ensure_profile_dirs("work").unwrap();
        let ws = tmp.path().join("my-repo");
        std::fs::create_dir_all(&ws).unwrap();

        let opts = LaunchOptions {
            tool: Tool::ClaudeAuto,
            workspace: ws.clone(),
            profile: "work".to_string(),
            resume_session_id: Some("sess-abc-123".to_string()),
            start_mode: SessionStartMode::New,
            ssh_agent_enabled: true,
            container_workspace_name: None,
            extra_mounts: Vec::new(),
        };

        let args = build_docker_run_args(
            &opts,
            &paths,
            "my-repo",
            "UTC",
            Some("/run/host-services/ssh-auth.sock"),
            false,
            &[],
        );

        assert!(args.contains(&format!("{LABEL_MANAGED}=true")));
        assert!(args.contains(&format!("{LABEL_TOOL}=claude-auto")));
        assert!(args.contains(&format!("{LABEL_PROFILE}=work")));
        assert!(args.contains(&format!("{LABEL_SESSION_ID}=sess-abc-123")));
        assert!(args.contains(&format!("{LABEL_SSH}=true")));
        assert!(args.contains(&"SSH_AUTH_SOCK=/run/host-services/ssh-auth.sock".to_string()));
        assert!(args.contains(&"CLAUDE_CONFIG_DIR=/root/.claude".to_string()));
        assert!(!args
            .iter()
            .any(|a| a.contains("/root/.claude.json") || a.contains("claude.json")));
        assert!(args
            .iter()
            .any(|a| a == "AI_COMMAND=claude --permission-mode auto --resume 'sess-abc-123'"));
        assert!(args.contains(&CLAUDE_IMAGE_NAME.to_string()));

        let mut opts_off = opts;
        opts_off.ssh_agent_enabled = false;
        let args_off = build_docker_run_args(
            &opts_off,
            &paths,
            "my-repo",
            "UTC",
            Some("/run/host-services/ssh-auth.sock"),
            false,
            &[],
        );
        assert!(args_off.contains(&format!("{LABEL_SSH}=false")));
        assert!(!args_off.iter().any(|a| a.starts_with("SSH_AUTH_SOCK=")));
        assert!(!args_off.iter().any(|a| a.contains("ssh-auth.sock")));
    }

    #[test]
    fn parse_docker_labels_splits_key_values() {
        let labels = parse_docker_labels(
            "ai-docker.managed=true,ai-docker.profile=work,ai-docker.tool=claude,ai-docker.ssh=false",
        );
        assert_eq!(labels.get(LABEL_MANAGED).map(String::as_str), Some("true"));
        assert_eq!(labels.get(LABEL_PROFILE).map(String::as_str), Some("work"));
        assert_eq!(labels.get(LABEL_TOOL).map(String::as_str), Some("claude"));
        assert_eq!(labels.get(LABEL_SSH).map(String::as_str), Some("false"));
    }

    #[test]
    fn resume_commands_generated_for_all_tools() {
        assert_eq!(
            Tool::Claude.default_ai_command(Some("s1"), SessionStartMode::New),
            "claude --resume 's1'"
        );
        assert_eq!(
            Tool::Codex.default_ai_command(Some("thread-1"), SessionStartMode::New),
            "codex resume -s danger-full-access 'thread-1'"
        );
        assert_eq!(
            Tool::OpenCode.default_ai_command(Some("ses_99"), SessionStartMode::New),
            "opencode -s 'ses_99'"
        );
        assert_eq!(
            Tool::Antigravity.default_ai_command(Some("conv-42"), SessionStartMode::New),
            "agy --conversation 'conv-42'"
        );
    }

    #[test]
    fn default_ai_commands_respect_new_vs_continue_recent_and_explicit_resume() {
        // New session launches cleanly without --continue / --last / -c
        assert_eq!(
            Tool::Claude.default_ai_command(None, SessionStartMode::New),
            "claude"
        );
        assert_eq!(
            Tool::ClaudeAuto.default_ai_command(None, SessionStartMode::New),
            "claude --permission-mode auto"
        );
        assert_eq!(
            Tool::ClaudeDangerous.default_ai_command(None, SessionStartMode::New),
            "claude --dangerously-skip-permissions"
        );
        assert_eq!(
            Tool::Codex.default_ai_command(None, SessionStartMode::New),
            "codex -s danger-full-access"
        );
        assert_eq!(
            Tool::OpenCode.default_ai_command(None, SessionStartMode::New),
            "opencode"
        );
        assert_eq!(
            Tool::Antigravity.default_ai_command(None, SessionStartMode::New),
            "agy"
        );

        // Continue most recent preserves fallback if no previous conversation exists
        assert_eq!(
            Tool::Claude.default_ai_command(None, SessionStartMode::ContinueRecent),
            "claude --continue || claude"
        );
        assert_eq!(
            Tool::ClaudeAuto.default_ai_command(None, SessionStartMode::ContinueRecent),
            "claude --permission-mode auto --continue || claude --permission-mode auto"
        );
        assert_eq!(
            Tool::Codex.default_ai_command(None, SessionStartMode::ContinueRecent),
            "codex resume --last -s danger-full-access || codex -s danger-full-access"
        );
        assert_eq!(
            Tool::OpenCode.default_ai_command(None, SessionStartMode::ContinueRecent),
            "opencode -c || opencode"
        );
    }

    #[test]
    fn resolve_repo_dir_checks_explicit_saved_and_ancestors() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());

        let fake_repo = home.join("my-repo");
        let nested = fake_repo.join("src");
        let not_a_repo = home.join("other-dir");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&not_a_repo).unwrap();
        std::fs::write(fake_repo.join("Dockerfile.claude"), "FROM ubuntu:24.04\n").unwrap();

        // Explicit valid repo succeeds; invalid explicit returns None
        assert_eq!(
            resolve_repo_dir(&store, Some(&fake_repo)).as_deref(),
            Some(fake_repo.as_path())
        );
        assert!(resolve_repo_dir(&store, Some(&not_a_repo)).is_none());

        // Ancestor lookup finds fake_repo from nested child dir
        assert_eq!(
            find_repo_in_ancestors(&nested).as_deref(),
            Some(fake_repo.as_path())
        );
        assert!(find_repo_in_ancestors(&not_a_repo).is_none());

        // Saved repo dir round-trip
        store.set_saved_repo_dir(&fake_repo).unwrap();
        assert_eq!(
            store.get_saved_repo_dir().as_deref(),
            Some(fake_repo.as_path())
        );
    }

    #[test]
    fn detached_launch_and_pty_attach_args_are_well_formed() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());
        let ws = home.join("demo");
        std::fs::create_dir_all(&ws).unwrap();

        let opts = LaunchOptions {
            tool: Tool::Claude,
            workspace: ws,
            profile: "default".to_string(),
            resume_session_id: None,
            start_mode: SessionStartMode::New,
            ssh_agent_enabled: false,
            container_workspace_name: None,
            extra_mounts: Vec::new(),
        };

        let (_, detached_args) = prepare_launch_args(&store, &opts, Some((42, 132))).unwrap();
        assert_eq!(detached_args[0], "run");
        assert_eq!(detached_args[1], "-d");
        assert!(detached_args.contains(&"--rm".to_string()));
        assert!(detached_args.contains(&"-it".to_string()));
        assert!(detached_args.contains(&"AI_DOCKER_DETACHED=1".to_string()));
        assert!(detached_args
            .last()
            .unwrap()
            .starts_with("stty rows 42 cols 132"));

        let attach = build_attach_pty_args("abc123def456", Some("demo"), 42, 132);
        assert_eq!(attach[0], "exec");
        assert_eq!(attach[1], "-it");
        assert!(attach.contains(&"LANG=C.UTF-8".to_string()));
        assert!(attach.contains(&"LC_ALL=C.UTF-8".to_string()));
        assert!(attach.contains(&"abc123def456".to_string()));
        assert!(attach.last().unwrap().contains("stty rows 42 cols 132"));
        assert!(attach.last().unwrap().contains("window-size latest"));
        assert!(attach.last().unwrap().contains("ignore-size"));
        assert!(attach.last().unwrap().contains("resize-window -A"));
        assert!(attach.last().unwrap().contains("mouse on"));
        assert!(attach.last().unwrap().contains("set-clipboard on"));
        assert!(attach.last().unwrap().contains("allow-passthrough on"));
        assert!(attach.last().unwrap().contains("xterm*:clipboard"));
        assert!(attach
            .last()
            .unwrap()
            .contains("Ms=\\E]52;%p1%s;%p2%s\\007"));
        assert!(attach.last().unwrap().contains("history-limit 50000"));
        assert!(attach
            .last()
            .unwrap()
            .contains("exec tmux -u attach -t 'demo'"));
    }

    #[test]
    fn parses_docker_images_timestamps_and_prefers_latest() {
        let sample = "\
my-claude-image\told\t2026-10-01 09:00:00 +0200 CEST
my-claude-image\t<none>\t2026-12-14 13:00:00 +0100 CET
my-claude-image\tlatest\t2026-12-14 12:40:08 +0100 CET
my-codex-image\tlatest\t2026-12-14 11:41:41 +0000 UTC
my-opencode-image\tlatest\t2026-12-14T10:00:00Z
other-repo\tlatest\t2026-12-14 12:00:00 +0100 CET
";
        let statuses = parse_docker_images_output(sample);

        assert!(statuses.claude.built);
        assert_eq!(
            statuses.claude.created_at.unwrap().to_rfc3339(),
            "2026-12-14T11:40:08+00:00"
        );
        assert!(!statuses.antigravity.built);
        assert!(statuses.antigravity.created_at.is_none());

        assert!(statuses.codex.built);
        assert_eq!(
            statuses.codex.created_at.unwrap().to_rfc3339(),
            "2026-12-14T11:41:41+00:00"
        );

        assert!(statuses.opencode.built);
        assert_eq!(
            statuses.opencode.created_at.unwrap().to_rfc3339(),
            "2026-12-14T10:00:00+00:00"
        );
    }

    #[test]
    fn resolve_extra_mounts_disambiguates_collisions_and_roundtrips_labels() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());
        let primary = home.join("my-app");
        let shared = home.join("libs").join("shared-lib");
        let front_api = home.join("frontend").join("api");
        let back_api = home.join("backend").join("api");
        let other_same_as_primary = home.join("other").join("my-app");
        for d in [
            &primary,
            &shared,
            &front_api,
            &back_api,
            &other_same_as_primary,
        ] {
            std::fs::create_dir_all(d).unwrap();
        }

        let resolved = resolve_extra_mounts(
            &store,
            &primary,
            "my-app",
            &[
                ExtraMount {
                    host_path: primary.clone(),
                    read_only: false,
                },
                ExtraMount {
                    host_path: shared.clone(),
                    read_only: false,
                },
                ExtraMount {
                    host_path: front_api.clone(),
                    read_only: true,
                },
                ExtraMount {
                    host_path: back_api.clone(),
                    read_only: false,
                },
                ExtraMount {
                    host_path: other_same_as_primary.clone(),
                    read_only: true,
                },
            ],
        );

        assert_eq!(resolved.len(), 4);
        assert_eq!(resolved[0].container_path, "/workspace/shared-lib");
        assert!(!resolved[0].read_only);
        assert_eq!(resolved[1].container_path, "/workspace/frontend-api");
        assert!(resolved[1].read_only);
        assert_eq!(resolved[2].container_path, "/workspace/backend-api");
        assert!(!resolved[2].read_only);
        assert_eq!(resolved[3].container_path, "/workspace/other-my-app");
        assert!(resolved[3].read_only);

        // Label round-trip through parse_docker_labels (must contain no commas or '=')
        let with_special = vec![ContainerExtraMount {
            host_path: PathBuf::from("/Users/alice/dir,with=special chars"),
            container_path: "/workspace/dir,with=special chars".into(),
            read_only: true,
        }];
        let encoded = encode_extra_mounts_label(&with_special).unwrap();
        assert!(!encoded.contains(','));
        assert!(!encoded.contains('='));
        let raw_labels =
            format!("ai-docker.managed=true,{LABEL_EXTRA_MOUNTS}={encoded},ai-docker.ssh=true");
        let parsed = parse_docker_labels(&raw_labels);
        assert_eq!(
            parsed.get(LABEL_SSH).map(String::as_str),
            Some("true"),
            "subsequent labels must not be corrupted"
        );
        let decoded = parse_extra_mounts_label(parsed.get(LABEL_EXTRA_MOUNTS).unwrap());
        assert_eq!(decoded, with_special);
    }

    #[test]
    fn build_docker_run_args_adds_extra_mounts_env_and_claude_add_dir() {
        let tmp = TempDir::new().unwrap();
        let home = resolve_path(tmp.path());
        let store = ProfileStore::with_home(home.clone());
        let _ = store.ensure_profile_dirs("work").unwrap();
        let ws = home.join("app");
        let shared = home.join("shared-lib");
        let docs = home.join("docs");
        let missing = home.join("does-not-exist");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(&docs).unwrap();

        let opts = LaunchOptions {
            tool: Tool::ClaudeAuto,
            workspace: ws.clone(),
            profile: "work".into(),
            resume_session_id: Some("sess-1".into()),
            start_mode: SessionStartMode::New,
            ssh_agent_enabled: false,
            container_workspace_name: None,
            extra_mounts: vec![
                ExtraMount {
                    host_path: shared.clone(),
                    read_only: false,
                },
                ExtraMount {
                    host_path: docs.clone(),
                    read_only: true,
                },
                ExtraMount {
                    host_path: missing,
                    read_only: false,
                },
            ],
        };

        let (_, args) = prepare_launch_args(&store, &opts, None).unwrap();
        assert!(args.contains(&format!("{}:/workspace/shared-lib", shared.display())));
        assert!(args.contains(&format!("{}:/workspace/docs:ro", docs.display())));
        assert!(!args.iter().any(|a| a.contains("does-not-exist")));
        assert!(
            args.contains(&"AI_DOCKER_EXTRA_MOUNTS=/workspace/shared-lib:/workspace/docs".into())
        );
        assert!(args
            .iter()
            .any(|a| a.starts_with(&format!("{LABEL_EXTRA_MOUNTS}="))));
        assert!(args.contains(
            &"AI_COMMAND=claude --permission-mode auto --resume 'sess-1' --add-dir '/workspace/shared-lib' --add-dir '/workspace/docs'"
                .to_string()
        ));

        // ContinueRecent appends --add-dir to both primary and fallback commands across Claude & Codex
        let cont_cmd = Tool::Claude.default_ai_command_with_extra_dirs(
            None,
            SessionStartMode::ContinueRecent,
            &["/workspace/shared-lib"],
        );
        assert_eq!(
            cont_cmd,
            "claude --continue --add-dir '/workspace/shared-lib' || claude --add-dir '/workspace/shared-lib'"
        );
        assert_eq!(
            Tool::Codex.default_ai_command_with_extra_dirs(
                None,
                SessionStartMode::ContinueRecent,
                &["/workspace/shared-lib"],
            ),
            "codex resume --last -s danger-full-access -c 'sandbox_workspace_write.writable_roots=[\"/workspace/shared-lib\"]' || codex -s danger-full-access -c 'sandbox_workspace_write.writable_roots=[\"/workspace/shared-lib\"]'"
        );
        assert_eq!(
            Tool::Codex.default_ai_command_with_extra_dirs(
                Some("thread-9"),
                SessionStartMode::New,
                &["/workspace/shared-lib"],
            ),
            "codex resume -s danger-full-access -c 'sandbox_workspace_write.writable_roots=[\"/workspace/shared-lib\"]' 'thread-9'"
        );
        assert_eq!(
            Tool::Antigravity.default_ai_command_with_extra_dirs(
                Some("conv-5"),
                SessionStartMode::New,
                &["/workspace/shared-lib"],
            ),
            "agy --conversation 'conv-5' --add-dir '/workspace/shared-lib'"
        );

        // Codex receives bind mounts + AI_DOCKER_EXTRA_MOUNTS + -s danger-full-access + writable_roots
        let codex_opts = LaunchOptions {
            tool: Tool::Codex,
            resume_session_id: None,
            ..opts.clone()
        };
        let (_, codex_args) = prepare_launch_args(&store, &codex_opts, None).unwrap();
        assert!(codex_args.contains(&format!("{}:/workspace/shared-lib", shared.display())));
        assert!(codex_args
            .contains(&"AI_DOCKER_EXTRA_MOUNTS=/workspace/shared-lib:/workspace/docs".into()));
        assert!(codex_args.contains(
            &"AI_COMMAND=codex -s danger-full-access -c 'sandbox_workspace_write.writable_roots=[\"/workspace/shared-lib\",\"/workspace/docs\"]'"
                .to_string()
        ));
        assert!(!codex_args.contains(&"CLAUDE_CONFIG_DIR=/root/.claude".to_string()));

        // Antigravity receives bind mounts + AI_DOCKER_EXTRA_MOUNTS + repeatable --add-dir
        let agy_opts = LaunchOptions {
            tool: Tool::Antigravity,
            resume_session_id: Some("conv-7".into()),
            ..opts.clone()
        };
        let (_, agy_args) = prepare_launch_args(&store, &agy_opts, None).unwrap();
        assert!(agy_args.contains(
            &"AI_COMMAND=agy --conversation 'conv-7' --add-dir '/workspace/shared-lib' --add-dir '/workspace/docs'"
                .to_string()
        ));

        // OpenCode receives bind mounts + AI_DOCKER_EXTRA_MOUNTS + OPENCODE_CONFIG_CONTENT allow rules
        let oc_opts = LaunchOptions {
            tool: Tool::OpenCode,
            resume_session_id: None,
            ..opts
        };
        let (_, oc_args) = prepare_launch_args(&store, &oc_opts, None).unwrap();
        assert!(oc_args.contains(&"AI_COMMAND=opencode".to_string()));
        let oc_cfg_arg = oc_args
            .iter()
            .find_map(|a| a.strip_prefix("OPENCODE_CONFIG_CONTENT="))
            .expect("expected OPENCODE_CONFIG_CONTENT env var for OpenCode extra mounts");
        let oc_cfg: Value = serde_json::from_str(oc_cfg_arg).unwrap();
        assert_eq!(
            oc_cfg["permission"]["external_directory"]["/workspace/shared-lib"],
            "allow"
        );
        assert_eq!(
            oc_cfg["permission"]["external_directory"]["/workspace/shared-lib/**"],
            "allow"
        );
        assert_eq!(
            oc_cfg["permission"]["external_directory"]["/workspace/docs/**"],
            "allow"
        );
    }
}
