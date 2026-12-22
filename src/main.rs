mod config;
mod docker;
mod hooks;
mod sessions;
mod tui;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use config::{resolve_path, ExtraMount, ProfileStore, SessionStartMode};
use docker::{
    attach_container_tmux, build_image, docker_available, launch_tool, list_running_containers,
    resolve_extra_mounts, resolve_repo_dir, LaunchOptions, Tool, BUILDABLE_TOOLS,
};
use hooks::{
    agy_hooks_installed, codex_hooks_installed, hooks_installed, install_agy_hooks,
    install_codex_hooks, install_hooks, install_opencode_hooks, opencode_hooks_installed,
    uninstall_agy_hooks, uninstall_codex_hooks, uninstall_hooks, uninstall_opencode_hooks,
};
use sessions::{format_relative_time, scan_all_sessions, SessionTool};
use std::env;
use std::path::{Path, PathBuf};
use tui::{run_tui, Tab};

#[derive(Parser, Debug)]
#[command(
    name = "ai-docker",
    version,
    about = "Cross-platform CLI & TUI for AI CLI containers with external AI session tracking"
)]
struct Cli {
    /// Override active workspace directory
    #[arg(short, long, global = true)]
    workspace: Option<PathBuf>,

    /// Initial TUI tab when invoked without a subcommand
    #[arg(long, value_enum, default_value_t = CliTab::Launch)]
    tab: CliTab,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Copy, Clone, Debug, ValueEnum)]
enum CliTab {
    Launch,
    Sessions,
    Workspaces,
}

impl From<CliTab> for Tab {
    fn from(t: CliTab) -> Self {
        match t {
            CliTab::Launch => Tab::Launch,
            CliTab::Sessions => Tab::Sessions,
            CliTab::Workspaces => Tab::Workspaces,
        }
    }
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// List and inspect tracked AI sessions (Claude, Codex, OpenCode, Antigravity)
    Sessions {
        /// Restrict to a specific profile
        #[arg(short, long)]
        profile: Option<String>,

        /// Restrict to a specific tool (claude, codex, opencode, antigravity)
        #[arg(short, long)]
        tool: Option<String>,

        /// Show only sessions with a live running Docker container
        #[arg(long)]
        live: bool,

        /// Output machine-readable JSON
        #[arg(long)]
        json: bool,

        /// Maximum number of sessions to show
        #[arg(short = 'n', long, default_value_t = 30)]
        limit: usize,
    },

    /// Launch an AI CLI container (claude, claude-auto, claude-dangerous, antigravity, codex, opencode)
    Launch {
        /// Tool to launch
        tool: String,

        /// Override profile name
        #[arg(short, long)]
        profile: Option<String>,

        /// Resume a specific session ID (claude --resume / codex resume / opencode -s / agy --conversation)
        #[arg(short, long)]
        resume: Option<String>,

        /// Continue the workspace's most recent conversation instead of starting a new session
        #[arg(short = 'c', long)]
        continue_recent: bool,

        /// Force enable SSH agent forwarding for this launch
        #[arg(long, conflicts_with = "no_ssh")]
        ssh: bool,

        /// Force disable SSH agent forwarding for this launch
        #[arg(long, conflicts_with = "ssh")]
        no_ssh: bool,

        /// Additional host directory to bind-mount (repeatable; optional :ro or :rw suffix)
        #[arg(short = 'm', long = "mount", value_name = "PATH[:ro|:rw]")]
        mount: Vec<String>,

        /// Ignore persisted extra mounts for this workspace during this launch
        #[arg(long)]
        no_extra_mounts: bool,

        /// Print the docker run command without executing it
        #[arg(long)]
        dry_run: bool,
    },

    /// Manage persisted extra mounted directories for the active workspace
    Mounts {
        #[command(subcommand)]
        action: Option<MountAction>,
    },

    /// Attach to a running AI container's tmux session (by container ID/name or Claude session ID)
    Attach {
        /// Container ID prefix, container name, or Claude session ID prefix
        target: String,
    },

    /// Manage Claude Code, Codex CLI, OpenCode & Antigravity CLI lifecycle hooks
    Hooks {
        #[command(subcommand)]
        action: HookAction,
    },

    /// List profiles or switch the active profile
    Profiles {
        /// Profile name to activate (creates it if new)
        name: Option<String>,
    },

    /// Build a Docker image (or all images) from the repository Dockerfiles
    Build {
        /// Tool image to build (claude, antigravity, codex, opencode, all)
        tool: String,

        /// Pass --no-cache to docker build
        #[arg(long)]
        no_cache: bool,

        /// Path to repository containing Dockerfile.<tool> (auto-detected if omitted)
        #[arg(long)]
        repo_dir: Option<PathBuf>,
    },
}

#[derive(Copy, Clone, Debug, ValueEnum, PartialEq, Eq)]
enum HookToolScope {
    All,
    Claude,
    Codex,
    Opencode,
    Antigravity,
}

#[derive(Subcommand, Debug)]
enum HookAction {
    /// Install tracking hooks into Claude, Codex, OpenCode, and/or Antigravity configs (preserves existing user hooks)
    Install {
        #[arg(short, long)]
        profile: Option<String>,
        /// Install for all profiles
        #[arg(long)]
        all: bool,
        /// Target tool hooks to install
        #[arg(long, value_enum, default_value_t = HookToolScope::All)]
        tool: HookToolScope,
    },
    /// Remove ai-docker tracking hooks from Claude, Codex, OpenCode, and/or Antigravity configs
    Uninstall {
        #[arg(short, long)]
        profile: Option<String>,
        /// Uninstall for all profiles
        #[arg(long)]
        all: bool,
        /// Target tool hooks to uninstall
        #[arg(long, value_enum, default_value_t = HookToolScope::All)]
        tool: HookToolScope,
    },
    /// Show hook installation status across profiles
    Status,
}

#[derive(Subcommand, Debug)]
enum MountAction {
    /// List primary workspace (locked) and persisted extra mounted directories
    List,
    /// Add or update an extra mounted directory for the active workspace
    Add {
        /// Host directory path to mount (may include optional :ro or :rw suffix)
        path: String,
        /// Mount directory read-only
        #[arg(long)]
        ro: bool,
    },
    /// Remove an extra mounted directory from the active workspace
    Remove {
        /// Host directory path (or container mount path/name) to unmount
        path: String,
    },
    /// Remove all extra mounted directories for the active workspace
    Clear,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let store = ProfileStore::from_env()?;
    let workspace = match cli.workspace {
        Some(p) => resolve_path(&p),
        None => env::current_dir().context("Failed to determine current directory")?,
    };

    match cli.command {
        None => run_tui(store, workspace, cli.tab.into()),
        Some(Commands::Sessions {
            profile,
            tool,
            live,
            json,
            limit,
        }) => cmd_sessions(
            &store,
            profile.as_deref(),
            tool.as_deref(),
            live,
            json,
            limit,
        ),
        Some(Commands::Launch {
            tool,
            profile,
            resume,
            continue_recent,
            ssh,
            no_ssh,
            mount,
            no_extra_mounts,
            dry_run,
        }) => cmd_launch(
            &store,
            &workspace,
            &tool,
            profile,
            resume,
            continue_recent,
            ssh,
            no_ssh,
            mount,
            no_extra_mounts,
            dry_run,
        ),
        Some(Commands::Mounts { action }) => cmd_mounts(&store, &workspace, action),
        Some(Commands::Attach { target }) => cmd_attach(&store, &target),
        Some(Commands::Hooks { action }) => cmd_hooks(&store, &workspace, action),
        Some(Commands::Profiles { name }) => cmd_profiles(&store, &workspace, name),
        Some(Commands::Build {
            tool,
            no_cache,
            repo_dir,
        }) => cmd_build(&store, &tool, no_cache, repo_dir),
    }
}

fn cmd_sessions(
    store: &ProfileStore,
    profile_filter: Option<&str>,
    tool_filter_raw: Option<&str>,
    live_only: bool,
    as_json: bool,
    limit: usize,
) -> Result<()> {
    let tool_filter = match tool_filter_raw {
        Some(raw) => match SessionTool::from_filter(raw) {
            Some(t) => Some(t),
            None => {
                bail!("Unknown tool '{raw}'. Valid options: claude, codex, opencode, antigravity")
            }
        },
        None => None,
    };

    let containers = if docker_available() {
        list_running_containers()
    } else {
        Vec::new()
    };
    let mut sessions = scan_all_sessions(store, profile_filter, tool_filter, &containers);
    if live_only {
        sessions.retain(|s| s.is_live());
    }
    sessions.truncate(limit);

    if as_json {
        println!("{}", serde_json::to_string_pretty(&sessions)?);
        return Ok(());
    }

    if sessions.is_empty() {
        println!("No AI sessions found.");
        return Ok(());
    }

    for s in &sessions {
        let live_mark = if s.is_live() { "●" } else { "○" };
        let branch = s.git_branch.as_deref().unwrap_or("-");
        let src = s.state_source.short_label();
        let full_ws = if s.has_missing_host_dir() {
            format!("{} (missing host dir)", s.display_workspace_full(store))
        } else {
            s.display_workspace_full(store)
        };
        let session_name = s.display_session_name();
        let summary = truncate(s.title(), 72);

        println!(
            "{} [{}] [{}]  {}  ({} · {} · {} tok · {} · {})",
            live_mark,
            s.tool.badge(),
            s.state.short_label(),
            full_ws,
            s.profile,
            branch,
            s.tokens.format_compact(),
            format_relative_time(s.updated_at),
            src,
        );
        if summary == session_name {
            println!("   {session_name}");
        } else {
            println!("   {session_name}  —  {summary}");
        }
    }

    println!(
        "\nShowing {} session(s). Tip: run `ai-docker --tab sessions` for live interactive tracking.",
        sessions.len()
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_launch(
    store: &ProfileStore,
    workspace: &Path,
    tool_str: &str,
    profile_opt: Option<String>,
    resume: Option<String>,
    continue_recent: bool,
    ssh: bool,
    no_ssh: bool,
    cli_mounts: Vec<String>,
    no_extra_mounts: bool,
    dry_run: bool,
) -> Result<()> {
    let Some(tool) = Tool::from_id(tool_str) else {
        bail!(
            "Unknown tool '{tool_str}'. Valid options: claude, claude-auto, claude-dangerous, antigravity, codex, opencode"
        );
    };

    let profile = profile_opt.unwrap_or_else(|| store.resolve_active_profile(workspace));
    let ssh_agent_enabled = if ssh {
        true
    } else if no_ssh {
        false
    } else {
        store.should_mount_ssh_agent(workspace)
    };

    let resolved_ws = resolve_path(workspace);
    let mut extra_mounts = if no_extra_mounts {
        Vec::new()
    } else {
        store.get_project_extra_mounts(&resolved_ws)
    };
    for spec in cli_mounts {
        let parsed = parse_cli_mount_spec(&spec, &resolved_ws, store, true)?;
        if parsed.host_path == resolved_ws {
            continue;
        }
        if let Some(existing) = extra_mounts
            .iter_mut()
            .find(|m| m.host_path == parsed.host_path)
        {
            existing.read_only = parsed.read_only;
        } else {
            extra_mounts.push(parsed);
        }
    }

    let opts = LaunchOptions {
        tool,
        workspace: workspace.to_path_buf(),
        profile,
        resume_session_id: resume,
        start_mode: if continue_recent {
            SessionStartMode::ContinueRecent
        } else {
            SessionStartMode::New
        },
        ssh_agent_enabled,
        container_workspace_name: None,
        extra_mounts,
    };

    let status = launch_tool(store, &opts, dry_run)?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}

fn parse_cli_mount_spec(
    raw: &str,
    base_dir: &Path,
    store: &ProfileStore,
    require_exists: bool,
) -> Result<ExtraMount> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Mount path cannot be empty.");
    }

    let (path_part, read_only) = if let Some((prefix, suffix)) = trimmed.rsplit_once(':') {
        if !prefix.is_empty() && suffix.eq_ignore_ascii_case("ro") {
            (prefix.trim(), true)
        } else if !prefix.is_empty() && suffix.eq_ignore_ascii_case("rw") {
            (prefix.trim(), false)
        } else {
            (trimmed, false)
        }
    } else {
        (trimmed, false)
    };

    let candidate = if path_part == "~" {
        store.home_dir.clone()
    } else if let Some(rest) = path_part
        .strip_prefix("~/")
        .or_else(|| path_part.strip_prefix("~\\"))
    {
        store.home_dir.join(rest)
    } else {
        let p = PathBuf::from(path_part);
        if p.is_relative() {
            base_dir.join(p)
        } else {
            p
        }
    };

    let resolved = resolve_path(&candidate);
    if require_exists && !resolved.is_dir() {
        bail!(
            "Extra mount directory does not exist: {}",
            resolved.display()
        );
    }
    Ok(ExtraMount {
        host_path: resolved,
        read_only,
    })
}

fn cmd_mounts(store: &ProfileStore, workspace: &Path, action: Option<MountAction>) -> Result<()> {
    let resolved_ws = resolve_path(workspace);
    let primary_name = store.unique_workspace_name(&resolved_ws);
    match action.unwrap_or(MountAction::List) {
        MountAction::List => {
            println!(
                "Workspace: {}  ->  /workspace/{}  [rw] [PRIMARY · locked]",
                store.format_display_path(&resolved_ws),
                primary_name
            );
            let saved = store.get_project_extra_mounts(&resolved_ws);
            if saved.is_empty() {
                println!("Extra mounts: (none)");
                return Ok(());
            }
            let resolved = resolve_extra_mounts(store, &resolved_ws, &primary_name, &saved);
            println!("Extra mounts ({}):", resolved.len());
            for m in resolved {
                let mode = if m.read_only { "ro" } else { "rw" };
                let missing = if m.host_path.is_dir() {
                    ""
                } else {
                    "  [MISSING]"
                };
                println!(
                    "  - {}  ->  {}  [{mode}]{missing}",
                    store.format_display_path(&m.host_path),
                    m.container_path
                );
            }
        }
        MountAction::Add { path, ro } => {
            let mut parsed = parse_cli_mount_spec(&path, &resolved_ws, store, true)?;
            if ro {
                parsed.read_only = true;
            }
            if parsed.host_path == resolved_ws {
                bail!(
                    "Primary workspace '{}' is always mounted (locked) and cannot be added as an extra mount.",
                    store.format_display_path(&resolved_ws)
                );
            }
            let mut mounts = store.get_project_extra_mounts(&resolved_ws);
            let updated = if let Some(existing) =
                mounts.iter_mut().find(|m| m.host_path == parsed.host_path)
            {
                existing.read_only = parsed.read_only;
                true
            } else {
                mounts.push(parsed.clone());
                false
            };
            store.set_project_extra_mounts(&resolved_ws, &mounts)?;
            let resolved = resolve_extra_mounts(store, &resolved_ws, &primary_name, &mounts);
            let target_dst = resolved
                .iter()
                .find(|m| m.host_path == parsed.host_path)
                .map(|m| m.container_path.as_str())
                .unwrap_or("/workspace/extra");
            let mode = if parsed.read_only { "ro" } else { "rw" };
            let verb = if updated { "Updated" } else { "Added" };
            println!(
                "{verb} extra mount: {} -> {} [{mode}]",
                store.format_display_path(&parsed.host_path),
                target_dst
            );
        }
        MountAction::Remove { path } => {
            let parsed = parse_cli_mount_spec(&path, &resolved_ws, store, false)?;
            if parsed.host_path == resolved_ws {
                bail!("Primary workspace cannot be unmounted (required to resume conversations).");
            }
            let mut mounts = store.get_project_extra_mounts(&resolved_ws);
            let resolved_list = resolve_extra_mounts(store, &resolved_ws, &primary_name, &mounts);
            let needle = path.trim();
            let before = mounts.len();
            mounts.retain(|m| {
                if m.host_path == parsed.host_path {
                    return false;
                }
                if let Some(entry) = resolved_list.iter().find(|r| r.host_path == m.host_path) {
                    if entry.container_path == needle
                        || entry
                            .container_path
                            .strip_prefix("/workspace/")
                            .is_some_and(|seg| seg == needle)
                    {
                        return false;
                    }
                }
                true
            });
            if mounts.len() == before {
                bail!("No extra mount matches '{path}'.");
            }
            store.set_project_extra_mounts(&resolved_ws, &mounts)?;
            println!("Removed extra mount '{path}'.");
        }
        MountAction::Clear => {
            store.set_project_extra_mounts(&resolved_ws, &[])?;
            println!("Cleared all extra mounts (primary workspace remains mounted).");
        }
    }
    Ok(())
}

fn cmd_attach(store: &ProfileStore, target: &str) -> Result<()> {
    let containers = list_running_containers();
    if let Some(c) = containers
        .iter()
        .find(|c| c.id.starts_with(target) || c.name == target)
    {
        let status = attach_container_tmux(&c.id, None)?;
        if !status.success() {
            std::process::exit(status.code().unwrap_or(1));
        }
        return Ok(());
    }

    let sessions = scan_all_sessions(store, None, None, &containers);
    if let Some(s) = sessions
        .iter()
        .find(|s| s.session_id.starts_with(target) && s.live_container.is_some())
    {
        let c = s.live_container.as_ref().unwrap();
        let status = attach_container_tmux(&c.id, None)?;
        if !status.success() {
            std::process::exit(status.code().unwrap_or(1));
        }
        return Ok(());
    }

    bail!("No running AI container matches '{target}'.");
}

fn cmd_hooks(store: &ProfileStore, workspace: &Path, action: HookAction) -> Result<()> {
    match action {
        HookAction::Status => {
            println!(
                "{:<16} {:<14} {:<14} {:<14} {:<14} CONFIG DIR",
                "PROFILE", "CLAUDE", "CODEX", "OPENCODE", "AGY"
            );
            println!("{}", "-".repeat(106));
            for profile in store.list_profiles() {
                let paths = store.profile_paths(&profile);
                let claude_on = hooks_installed(&paths.claude_config);
                let codex_on = codex_hooks_installed(&paths.codex_config);
                let opencode_on = opencode_hooks_installed(&paths.opencode_config);
                let agy_on = agy_hooks_installed(&paths.antigravity_config);
                println!(
                    "{:<16} {:<14} {:<14} {:<14} {:<14} {}",
                    profile,
                    if claude_on {
                        "Installed"
                    } else {
                        "Not Installed"
                    },
                    if codex_on {
                        "Installed"
                    } else {
                        "Not Installed"
                    },
                    if opencode_on {
                        "Installed"
                    } else {
                        "Not Installed"
                    },
                    if agy_on { "Installed" } else { "Not Installed" },
                    paths
                        .claude_config
                        .parent()
                        .unwrap_or(&paths.claude_config)
                        .display()
                );
            }
        }
        HookAction::Install { profile, all, tool } => {
            let targets = if all {
                store.list_profiles()
            } else {
                vec![profile.unwrap_or_else(|| store.resolve_active_profile(workspace))]
            };
            for p in targets {
                let paths = store.ensure_profile_dirs(&p)?;
                if matches!(tool, HookToolScope::All | HookToolScope::Claude) {
                    install_hooks(&paths.claude_config)?;
                    println!(
                        "Installed Claude tracking hooks for profile '{}' ({}).",
                        p,
                        paths.claude_config.join("settings.json").display()
                    );
                }
                if matches!(tool, HookToolScope::All | HookToolScope::Codex) {
                    install_codex_hooks(&paths.codex_config)?;
                    println!(
                        "Installed Codex tracking hooks for profile '{}' ({}).",
                        p,
                        paths.codex_config.join("hooks.json").display()
                    );
                }
                if matches!(tool, HookToolScope::All | HookToolScope::Opencode) {
                    install_opencode_hooks(&paths.opencode_config)?;
                    println!(
                        "Installed OpenCode tracking plugin for profile '{}' ({}).",
                        p,
                        paths
                            .opencode_config
                            .join("plugins")
                            .join("ai-docker-hook.js")
                            .display()
                    );
                }
                if matches!(tool, HookToolScope::All | HookToolScope::Antigravity) {
                    install_agy_hooks(&paths.antigravity_config)?;
                    println!(
                        "Installed Antigravity tracking hooks for profile '{}' ({}).",
                        p,
                        paths
                            .antigravity_config
                            .join("config")
                            .join("hooks.json")
                            .display()
                    );
                }
            }
        }
        HookAction::Uninstall { profile, all, tool } => {
            let targets = if all {
                store.list_profiles()
            } else {
                vec![profile.unwrap_or_else(|| store.resolve_active_profile(workspace))]
            };
            for p in targets {
                let paths = store.profile_paths(&p);
                if matches!(tool, HookToolScope::All | HookToolScope::Claude) {
                    uninstall_hooks(&paths.claude_config)?;
                    println!("Removed ai-docker Claude tracking hooks for profile '{p}'.");
                }
                if matches!(tool, HookToolScope::All | HookToolScope::Codex) {
                    uninstall_codex_hooks(&paths.codex_config)?;
                    println!("Removed ai-docker Codex tracking hooks for profile '{p}'.");
                }
                if matches!(tool, HookToolScope::All | HookToolScope::Opencode) {
                    uninstall_opencode_hooks(&paths.opencode_config)?;
                    println!("Removed ai-docker OpenCode tracking plugin for profile '{p}'.");
                }
                if matches!(tool, HookToolScope::All | HookToolScope::Antigravity) {
                    uninstall_agy_hooks(&paths.antigravity_config)?;
                    println!("Removed ai-docker Antigravity tracking hooks for profile '{p}'.");
                }
            }
        }
    }
    Ok(())
}

fn cmd_profiles(store: &ProfileStore, workspace: &Path, name: Option<String>) -> Result<()> {
    if let Some(target) = name {
        store.set_active_profile(&target, Some(workspace))?;
        println!("Activated profile '{target}'.");
        return Ok(());
    }
    let active = store.resolve_active_profile(workspace);
    println!("Active profile: {active}");
    println!("Available profiles:");
    for p in store.list_profiles() {
        let marker = if p == active { "*" } else { " " };
        let paths = store.profile_paths(&p);
        let mut enabled_tools = Vec::new();
        if hooks_installed(&paths.claude_config) {
            enabled_tools.push("claude");
        }
        if codex_hooks_installed(&paths.codex_config) {
            enabled_tools.push("codex");
        }
        if opencode_hooks_installed(&paths.opencode_config) {
            enabled_tools.push("opencode");
        }
        if agy_hooks_installed(&paths.antigravity_config) {
            enabled_tools.push("agy");
        }
        let hooks_badge = if enabled_tools.is_empty() {
            String::new()
        } else {
            format!("  [hooks: {}]", enabled_tools.join("+"))
        };
        println!(" {marker} {p}{hooks_badge}");
    }
    Ok(())
}

fn cmd_build(
    store: &ProfileStore,
    tool_str: &str,
    no_cache: bool,
    repo_dir: Option<PathBuf>,
) -> Result<()> {
    let targets: Vec<Tool> = if tool_str.trim().eq_ignore_ascii_case("all") {
        BUILDABLE_TOOLS.to_vec()
    } else {
        match Tool::from_id(tool_str) {
            Some(t) => vec![t],
            None => bail!(
                "Unknown tool '{tool_str}'. Valid options: claude, antigravity, codex, opencode, all"
            ),
        }
    };

    let Some(dir) = resolve_repo_dir(store, repo_dir.as_deref()) else {
        bail!(
            "Could not locate repository containing Dockerfile.claude. Pass --repo-dir <path> or set AI_DOCKER_REPO_DIR."
        );
    };
    let _ = store.set_saved_repo_dir(&dir);

    let mut failed = Vec::new();
    for (i, tool) in targets.iter().enumerate() {
        println!(
            "=== [{}/{}] Building {} ({}) from {} ===",
            i + 1,
            targets.len(),
            tool.display_name(),
            tool.image_name(),
            dir.display()
        );
        let status = build_image(&dir, *tool, no_cache)?;
        if !status.success() {
            failed.push(tool.image_name());
        }
    }
    if !failed.is_empty() {
        bail!("Build failed for: {}", failed.join(", "));
    }
    Ok(())
}

fn truncate(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let out: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() && max_chars > 3 {
        let trimmed: String = out.chars().take(max_chars - 3).collect();
        format!("{trimmed}...")
    } else {
        out
    }
}
