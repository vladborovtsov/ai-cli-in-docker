### Why AI CLI in Docker?

This document explains the rationale behind running AI CLI tools inside Docker containers and the specific problems `ai-docker` solves.

#### 1. Layered Security (Defense in Depth)
While many AI tools (such as Claude Code) implement internal sandboxing mechanisms, those sandboxes primarily guard code *generated* by the AI.
* **Internal Sandbox**: Focuses on constraining commands or scripts invoked during a session.
* **Docker Sandbox**: Isolates your host system from the **AI CLI tool itself**. Even with a trusted tool (or when running Claude in Auto / Dangerous Mode), containerization ensures the process only sees the single mounted project directory under `/workspace/<name>`. Your unrelated host directories, shell history, and SSH keys remain isolated (SSH agent forwarding is disabled per project by default and only mounts the agent socket when explicitly enabled — never copying private keys).

#### 2. Host System Hygiene
AI CLIs bring heavy, fast-moving runtime dependencies (Node.js versions, Python packages, CLI updaters, auxiliary utilities).
* **Version Isolation**: Run Claude Code, OpenAI Codex, OpenCode, and Google Antigravity CLI side by side without conflicting runtimes or polluting global host `npm` / `pip` environments.
* **Consistent Tooling**: Every container includes a predictable Linux environment (`git >= 2.45` with reftable support, `gh`, `uv`/`uvx`, `lazygit`, `tmux`, `htop`, `jq`, `bat`) plus optional per-repo `.ai-docker/autoexec.sh` bootstrapping.

#### 3. Unified Multi-Tool Workspace & External Session Tracking
Managing multiple concurrent AI agents across terminal tabs quickly gets messy. `ai-docker` pairs container isolation with a single cross-platform Rust CLI & 4-tab TUI:
* **Embedded Multi-Tab Terminal**: Launch and switch between live containerized `tmux` sessions (with AI CLI, extra shells, `lazygit`, and `htop`) from one TUI window, with host file drag-and-drop, clipboard screenshot staging, and suspend/restore across quits.
* **External Read-Only Session Tracking**: Inspect historical and live sessions across all four AI CLIs outside the containers, with non-destructive lifecycle hooks surfacing `[PERM!]`, `[TOOL]`, and `[READY]` states plus desktop/terminal/`ntfy.sh` notifications.

#### 4. Solving Persistence and Multi-Account Isolation
Raw ephemeral containers lose authentication, config, and session transcripts as soon as they stop. `ai-docker` solves this cleanly with isolated host profiles:
* **Profile-Scoped Config Mounts**: Credentials, settings, transcripts, and `gh` logins persist under `~/.ai-docker-profiles/<profile>/` (for example, `default`, `work`, `personal`) and map cleanly into each container.
* **Seamless Git Identity**: Host Git configuration is synced into the active profile mount without triggering macOS VirtioFS single-file bind-mount issues.

#### Summary
A CLI's built-in sandbox is a **soft sandbox**; Docker provides **OS-level hard isolation**. `ai-docker` combines that isolation with a portable, multi-profile AI workstation experience across macOS, Linux, and Windows.
