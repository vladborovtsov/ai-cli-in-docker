# Changelog

All notable changes to `ai-cli-in-docker` (`ai-docker`) are documented in this file.

---

## [Unreleased]

### Added
- **Inline New Folder Creation in Visual Directory Browser (`Ctrl+B` → `Ctrl+N`)**:
  - Press **`Ctrl+N`** (or select the **`+ New folder...`** row and press `Enter`) inside the `Ctrl+B` visual directory browser when selecting a workspace, adding an extra mount, or resuming a session in another directory to create single or nested relative directories (`fs::create_dir_all`) inline with live path preview, validation (rejecting empty, `..`, absolute, `~`, and existing collisions), and clipboard paste support.
  - Typing a non-matching filter automatically focuses **`+ Create "<filter>"...`** and pre-fills the draft; submitting creates the folder, closes the browser, and populates the directory prompt ready for a single final `Enter`.
  - Upgraded the directory browser modal footer to derive shortcuts from `DIR_PICKER_BINDINGS` / `DIR_PICKER_NEW_DIR_BINDINGS` and pack width-aware hints via `fit_footer_segments` (while disabling creation in the Build repository picker).
- **Persistent Multi-Directory Bind Mounts (`m` Mounts Manager Modal & CLI)**:
  - Mount additional host directories alongside a workspace's primary directory as siblings under `/workspace/<basename>` (automatically disambiguated via home-relative dashed naming and numeric suffixes on collision).
  - **Primary Workspace Protection**: The primary workspace directory where a conversation is anchored is always mounted read-write and marked `[LOCKED]` — preventing unmounting so Claude Code, Codex, OpenCode, and Antigravity sessions can always resume cleanly across restarts.
  - **Per-Mount Permissions & 4-Tool Parity**: Toggle extra mounts individually between Read-Write (`rw`, default) and Read-Only (`ro`); Claude Code (`claude`, `claude-auto`, `claude-dangerous`) and Antigravity CLI (`agy`) automatically receive repeatable `--add-dir` flags, OpenAI Codex (`codex` / `codex resume`) receives `-c sandbox_workspace_write.writable_roots=[...]` (avoiding Codex `resume --add-dir` confirmation errors), OpenCode receives non-destructive `OPENCODE_CONFIG_CONTENT` `permission.external_directory` allow rules, and all containers expose `AI_DOCKER_EXTRA_MOUNTS`.
  - **Interactive Mounts Manager Modal (`m` on Tabs 1–3 & `F8`/`Ctrl+Q` → `m` in Tab 4)**: Add directories with `Tab` autocomplete and `Ctrl+B` visual folder browser, remove extra mounts, and toggle `ro`/`rw`. For running containers, changes are staged and applied in one stop-and-restart flow (mirroring the SSH toggle) that persists settings, resumes the session automatically, and re-attaches in place at the same Tab 4 slot.
  - **Persistence, Indicators & Paste Bridge**: Persists per primary workspace in `~/.ai-docker-profiles/project-extra-mounts.json` (plus `ai-docker.extra-mounts` container labels and `suspended-sessions.json`), surfaces `[+N dirs]` / `[+N DIRS]` indicators across Tabs 1–4 and footers, and rewrites dragged/dropped host files inside extra mounted directories directly to their `/workspace/<extra>/...` container paths without `docker cp` staging.
  - **CLI Parity**: Added repeatable `-m`/`--mount <PATH[:ro|:rw]>` and `--no-extra-mounts` flags to `ai-docker launch`, plus the `ai-docker mounts <list|add|remove|clear>` subcommand.
- **Preinstalled `uv` / `uvx` Across All 4 AI CLI Images**: Added `scripts/uv-install` and installed `uv` and `uvx` into `/usr/local/bin` in `Dockerfile.claude`, `Dockerfile.antigravity`, `Dockerfile.codex`, and `Dockerfile.opencode` (with verification in `tests/verify_container.sh`) so Python-based stdio MCP servers (e.g., `uvx mcp-atlassian`) work out of the box across container restarts.
- **Automatic Copy-to-Pasteboard on Selection in Tab 4 (OSC 52 + Native `vt100` Fallback)**:
  - Intercepts container **OSC 52** clipboard writes in `EmbeddedTerminal`'s PTY reader (with `?` read queries blocked, background-tab focus gating, and streaming chunk support) and enables `set-clipboard on`, `allow-passthrough on`, and `xterm*:clipboard` / `Ms` in `tmux` on both attach (working immediately for already-running containers) and container startup so drag-selecting, double/triple-clicking, or copying inside `tmux`, Claude Code, Codex, OpenCode, or Antigravity lands directly on the host pasteboard without toggling `[SEL MODE]`.
  - Copies asynchronously via native host clipboard tools (`pbcopy` on macOS, `wl-copy`/`xclip`/`xsel`/WSL `clip.exe` on Linux, `clip.exe`/PowerShell `Set-Clipboard` on Windows) with automatic OSC 52 host pass-through over SSH or headless sessions, and flashes a brief auto-expiring `[COPIED ...]` confirmation pill in Tab 4's top bar.
  - Clamps active mouse drags/releases that drift onto Tab 4 chrome so `tmux` copy-mode completes cleanly on edge release, and adds native `vt100` drag-to-select highlighting and auto-copy (preserving soft-wrapped lines and wide characters) when `MouseProtocolMode::None`.

### Changed
- **OpenAI Codex Container Sandbox Mode**: Default `codex` launches (new, continue, and resume) now pass `-s danger-full-access` so Codex relies on Docker's container and `:ro` bind-mount isolation instead of failing with `bubblewrap` user-namespace errors inside Docker.
- **Concise Notification Workspace & Session Labels**: Multi-channel notifications (OS Desktop, OSC 9/777, and `ntfy.sh`) now display the short host directory basename (e.g., `my-repo` instead of `IdeaProjects-my-repo`) and fall back to the first prompt when a session has no custom title or slug, matching Tab 4 terminal tab chips.

### Fixed
- **Claude Code `.claude.json` & MCP Server Persistence (`CLAUDE_CONFIG_DIR`)**: Export `CLAUDE_CONFIG_DIR=/root/.claude` for all Claude Code launches (`claude`, `claude-auto`, `claude-dangerous`) instead of symlinking `/root/.claude.json` to `/root/.claude/claude.json`, preventing atomic file rewrites (such as `claude mcp add`) from replacing the symlink in the ephemeral container root and losing changes on exit. Existing profile `claude.json` files are automatically migrated to `.claude.json` inside `claude-docker-config` on launch, and `Dockerfile.claude` removes the unused build-time `/root/.claude.json`.

---

## [0.1.0] — 2026-12-19

First release of the cross-platform `ai-docker` Rust CLI and 4-tab `ratatui` TUI on `master` (merged from the `rust` branch), replacing the legacy Bash/PowerShell scripts archived on the [`shell_flavour`](https://github.com/vladborovtsov/ai-cli-in-docker/tree/shell_flavour) tag.

### Added

#### 1. `ai-docker` Rust CLI & Interactive 4-Tab TUI
- **Tab 1 — `Launch` (IDE Start Screen)**:
  - Unified Setup card with interactive workspace folder picker/creator (`w`, supporting `Tab` autocomplete and `Ctrl+B` visual directory browser), profile switcher (`p`), per-workspace SSH toggle (`s`), 4-tool hooks toggle (`h`), and inline segmented **Session** mode switch (`New Session` [default] vs `Continue Most Recent`, `c` / `←` / `→`).
  - Launches any tool (`claude`, `claude-auto`, `claude-dangerous`, `codex`, `opencode`, `antigravity`) directly into an embedded terminal tab.
  - Displays live Docker image build status, build date, and relative age (`Built (YYYY-MM-DD · age)`), active containers, and startup loading indicators while the initial background snapshot loads.
- **Tab 2 — `AI Sessions` (External Session Tracker & Inspector)**:
  - Aggregates historical and live sessions across all **4 AI CLIs** outside the containers using a read-only background scanner (`1.5s` async refresh + mtime/WAL parse caching):
    - **Claude Code**: `projects/**/*.jsonl` + `sessions-index.json` (including `/rename` custom titles & slugs) + optional non-destructive lifecycle hooks (`ai-docker hooks install`) for real-time tool & permission alerts (`WaitingPermission`).
    - **OpenAI Codex**: Modern & legacy `sessions/**/rollout-*.jsonl` (prompts, tool calls, token totals, git branch, `cwd`), automatically filtering blank empty sessions while retaining live/titled ones, plus optional native **`hooks.json`** + **`[hooks.state]`** lifecycle hooks (`SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PermissionRequest`, `Stop`, `Interrupt`, `SessionEnd`) for real-time `[PERM!]` / `[READY]` tracking and notifications.
    - **OpenCode**: Read-only `opencode.db` SQLite queries + WAL invalidation + legacy JSON session fallback, plus optional zero-dependency local ES module plugin (`/root/.config/opencode/plugins/ai-docker-hook.js`) tracking `permission.asked`, `question.asked`, `tool.execute.before`/`after`, `session.status`, `session.idle`, and `session.deleted` for real-time `[PERM!]` / `[READY]` badges and notifications.
    - **Antigravity CLI**: `brain/**/transcript.jsonl` (unwrapping `<USER_REQUEST>` XML tags and accumulating token counts from `PLANNER_RESPONSE`) + `cache/conversation_metadata.json` (auto-generated titles, previews, and workspace URIs) + `cache/last_conversations.json`, plus optional lifecycle hooks (`/root/.gemini/config/hooks.json` tracking `SessionStart`, `PreInvocation`, `PreToolUse` including `ask_question` → `[PERM: Question]`, `PostToolUse`, and `Stop`) for real-time tool/ready tracking and notifications.
  - Collapsible grouping (`g` cycles `Workspace` / `Profile` / `Tool` / `Flat`; `z` folds/unfolds all; `←`/`→`/`Space` expands/collapses).
  - Filter stack: **Status filter** (`f`: `All` / `Live Only` / `Current Workspace`), **Tool filter** (`t`), **Project Scope** (`p` or jumped from Tab 3 `s`), and live incremental multi-word **`/` search**.
  - Resumes historical sessions (`Enter`, `A`/`D` for Claude Auto/Dangerous, `w` for **Resume in Another Directory** when host dirs move or go missing) and re-attaches directly to already-running containers (`Enter` / `a`).
- **Tab 3 — `Workspaces` (Recent Projects & Profiles)**:
  - Collapsible grouping for recent projects (`g`: `Profile` / `Parent Dir` / `Flat`), pinning the active profile first and showing per-profile AI hook badges.
  - Inline per-project session badges (`· N sess` / `· N sess · M live`) and a live right-bottom **Project Sessions Preview** panel.
  - Press **`s`** on any highlighted project to open **Tab 2** pre-scoped to that project; press **`/`** to search recent projects incrementally.
  - Manage profiles (`n` to create, `Enter` to activate) and toggle Claude + Codex + OpenCode + Antigravity tracking hooks per profile (`H`).
- **Tab 4 — `Terminal` (Embedded PTY Workspace)**:
  - Embeds live `docker exec -it ... tmux attach` sessions directly inside the TUI using `portable-pty` and `vt100` (`10,000`-line host scrollback buffer).
  - **Three-line terminal tabs bar**: each tab chip shows status dot, index, and **directory name** on Line 1, **conversation name** on Line 2, and **`[profile] / <tool> · <status>`** on Line 3 (showing green `READY` when waiting for input vs gray `LIVE` when idle across all tools, with aligned cell widths and sliding overflow around the active tab).
  - Supports multi-tab terminal multiplexing, **`F8` / `Ctrl+Q` Quick-Switch modal** (showing per-tab live/permission badges, branch, `[SSH: ON/OFF]`, and `1-9` jump, leaving `Ctrl+]` free for Claude Code CLI), **`Ctrl+\` / `F12`** Manager/Terminal flip, **`Ctrl+2/6` / `F10/F11`** (`Ctrl+PgUp/PgDn`, `Alt+Left/Right`) prev/next tab cycling, and **`Ctrl+Alt+W`** / clean detach close.
  - **Live terminal resize propagation**, full-viewport startup restore sizing (`terminal.size()` sampled before auto-restore + detached PID 1 `tmux` `ignore-size` isolation), UTF-8 + DEC Special Graphics (`ESC ( 0`) box-drawing translation, and protocol-aware **mouse capture** (`F9` / `Ctrl+_` switches to `[SEL MODE]` for native drag selection).
  - **Native Bracketed Paste Mode** (`EnableBracketedPaste` + `DECSET ?2004h` tracking + chunked `4096`-byte FIFO PTY writer queue) so huge multiline clipboard pastes arrive atomically as `[Pasted text ...]` in Claude Code instead of splitting into multiple Enter-submitted messages. Also handles paste into `/` search and modal text inputs.
  - **Host File Drag-and-Drop & Clipboard Screenshot Paste**:
    - Dropping or pasting existing host file path(s) into Tab 4 automatically rewrites paths already inside the workspace to `/workspace/<name>/...`, and copies external files (up to `50 MB`) asynchronously into disposable `/tmp/ai-docker-paste/` via `docker cp`.
    - Pressing **`Ctrl+V`** (or explicit **`F7`** / **`Ctrl+Alt+V`**) in Tab 4 extracts system clipboard image data (PNG/TIFF via native OS clipboard tools), stages it into `/tmp/ai-docker-paste/clipboard-*.png` in the background, and injects the container path via bracketed paste (passing raw `Ctrl+V` untouched when no image is on the clipboard).
  - **Low-CPU Idle & Adaptive Tab 4 Background Sync**:
    - While working on Tab 4 (`Terminal`), `RefreshWorker` switches to two-tier adaptive sync: lightweight `stat`-gated hook badge polling (`[PERM!]`, `[TOOL]`, `[THINK]`, `[READY]`, `[LIVE]`) without running `docker ps` or transcript/SQLite scans, paired with throttled full Docker snapshots (auto-refreshing immediately when returning to Manager tabs `1–3`).
    - Added dirty-gated Tab 4 rendering (`EmbeddedTerminal::take_dirty()`) so idle terminal views skip redundant 60 Hz redraws until new PTY output, user input, resize, scroll, or badge changes occur.
- **Keyboard Shortcuts Help Modal (`?` / `F1`), Width-Aware Footers & Single-Source-of-Truth Keybindings**:
  - Press **`?`** or **`F1`** from any Manager tab—or **`F1`** directly (or **`F8` / `Ctrl+Q` → `?`**) from Tab 4 (`Terminal`)—to open a scrollable keyboard shortcuts overlay with the active tab's section promoted first (`[current]`) and a pinned close bar.
  - Manager and Tab 4 footer bars dynamically pack prioritized hints to the available terminal width so **`?: Help`**, **`F1: Help`**, **`q: Quit`**, and **`[SSH: ON/OFF]`** remain visible without clipping on 80–120 column terminals.
  - Consolidated TUI keybindings across all tabs and modals into a single declarative registry (`src/tui/keybindings.rs`) driving input dispatch, Help modal rows, and footer hints from one definition.

#### 2. Per-Container SSH Isolation & Bottom-Line Indicator (`F8` / `Ctrl+Q` → `s`)
- Tracks `ai-docker.ssh=true|false` container labels (and inspects `Config/Env` / mounts for legacy containers).
- Displays a flush-right **`[SSH: ON]`** / **`[SSH: OFF]`** indicator in both Tab 4 and Manager Tab footers.
- Containers with SSH OFF mount no host SSH socket at all; toggling SSH from **`F8` / `Ctrl+Q` → `s`** prompts for confirmation, persists the workspace SSH setting, cleanly stops & relaunches the container with the resumed session, and re-attaches in place at the same Tab 4 slot.

#### 3. Session Suspend / Restore & `o` Options Modal
- Interactive **`o` Options Modal** persisting settings in `~/.ai-docker-profiles/options.json`:
  - **On quit** (3-way segmented switch): `Stop & Save` (default — saves `~/.ai-docker-profiles/suspended-sessions.json` with exact tool mode, session ID, workspace, SSH state, and Tab 4 order, then stops containers), `Keep Running`, or `Stop (No Restore)`.
  - **Tab 1 launch**: `New Session` / `Continue Most Recent`.
  - **Auto-restore on startup** and **Re-open Tab 4 terminals on restore** toggles.
  - **Tab 4 sync**: configurable inline segmented switch (`Fast` [`1.5s`], `Balanced` [default: `2s` hooks / `10s` full], `Low CPU` [`5s` hooks / `30s` full], `Paused` [freeze on Tab 4 until switching back]).
  - **Recent projects limit**: default is `100` (configurable via inline presets `30`, `50`, `100`, `200`, `500` or `AI_DOCKER_MAX_RECENTS`).
  - **Multi-Channel Notifications & `ntfy.sh` (`o` → `n` / `Notifications`)**:
    - Enable any combination of **Native OS Desktop** (`osascript` / `notify-send` / Windows Toast), **Terminal Escape** (`OSC 9` / `OSC 777` banner + Dock badge), **Terminal Bell** (`\x07`), and **`ntfy.sh` HTTP Push** (async via `curl --config -` with configurable Topic, Subject/Title prefix, custom Server URL, and Bearer token / `AI_DOCKER_NTFY_TOKEN`).
    - Triggers on real live state transitions (**Permission Requested `[PERM!]`** and **Agent Ready / Turn Finished** across Claude, Codex, OpenCode, and Antigravity), with `Always` / `Smart` / `Background` focus rules, sound toggle, per-session cooldown (`0s`–`60s`), and a **Send Test Notification `[t]`** button with per-channel delivery feedback.
  - Quick actions: **`S`** (Stop, Save & Quit Now), **`R`** (Restore Saved Snapshot), **`X`** (Discard Saved Snapshot).

#### 4. Embedded Docker Build Modal (`b`) & CLI Subcommands
- Press **`b`** from any Manager tab to build/rebuild `claude`, `antigravity`, `codex`, `opencode`, or `all` with streaming ANSI-cleaned logs, optional `--no-cache`, cancellation, and automatic repository discovery (`ai-docker build`).
- Added headless CLI subcommands:
  - `ai-docker sessions [--profile] [--tool] [--live] [--json] [-n <limit>]`
  - `ai-docker launch <tool> [--resume <id>] [-c|--continue-recent] [--ssh|--no-ssh] [--dry-run]`
  - `ai-docker attach <id-or-session>`
  - `ai-docker hooks <install|uninstall|status> [--tool all|claude|codex|opencode|antigravity] [--profile] [--all]`
  - `ai-docker profiles [name]`
  - `ai-docker build <claude|antigravity|codex|opencode|all> [--no-cache] [--repo-dir]`

### Changed
- **Repository Layout & Packaging**: Promoted the Rust crate (`Cargo.toml`, `Cargo.lock`, `src/`, `tests/cli_integration.rs`) from `cli/` to the repository root, relocated `src/mock_uid.c` to `docker/mock_uid.c` (updated `Dockerfile.claude`), and added `.dockerignore` to keep `target/` and `.git/` out of Docker build contexts.
- **Cross-Platform CI & Test Runners**: Replaced Bash/Pester CI with a cross-platform Rust GitHub Actions workflow (`ubuntu-latest`, `macos-latest`, `windows-latest` running `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test --locked`), updated `run-tests.sh` / `run-tests.ps1` for containerized Rust checks + optional `--images` / `-Images` Docker verification, and hardened Windows path/home handling (`AI_DOCKER_HOME`, verbatim `\\?\` stripping, and Windows backslash paste parsing).
- **Documentation**: Rewrote `README.md` (covering `cargo install`, Linux containerized build, shell alias auto-rebuild, migration & terminal/workflow integration guides, full keybindings/CLI reference, and a notice pointing legacy shell users to the `shell_flavour` tag) and refreshed `WHY.md` and `AGENTS.md`.

### Removed
- Removed legacy Bash/Zsh and PowerShell wrapper scripts (`activate.sh`, `ai-docker.sh`, `activate.ps1`, `ai-docker.ps1`) and their Python/Pester test suites (`tests/test_bash_*.py`, `tests/PesterTests.Tests.ps1`). The complete legacy shell version remains available on the `shell_flavour` git tag.

### Compatibility
- Fully backward-compatible with existing `~/.ai-docker-profiles/` layouts, profile configs, `ai-docker-recents`, `project-profiles`, `project-ssh-settings`, and unlabeled containers started via `shell_flavour`.

---

## [`shell_flavour`](https://github.com/vladborovtsov/ai-cli-in-docker/tree/shell_flavour) — Legacy Shell Edition
- Archived final revision of the Bash/Zsh (`activate.sh`, `ai-docker.sh`) and Windows PowerShell (`activate.ps1`, `ai-docker.ps1`) scripts and Dockerfiles (including Git ≥ 2.45 reftable support).
