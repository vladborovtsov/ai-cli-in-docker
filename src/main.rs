mod config;
mod docker;
mod hooks;
mod sessions;
mod tui;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use config::{resolve_path, ProfileStore, SessionStartMode};
use docker::{
    attach_container_tmux, build_image, docker_available, launch_tool, list_running_containers,
    resolve_repo_dir, LaunchOptions, Tool, BUILDABLE_TOOLS,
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

        /// Print the docker run command without executing it
        #[arg(long)]
        dry_run: bool,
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
            dry_run,
        ),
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
    };

    let status = launch_tool(store, &opts, dry_run)?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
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
