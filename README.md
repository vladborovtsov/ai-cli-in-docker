# AI CLI in Docker (`ai-docker`)

Run AI coding CLIs (**Claude Code**, **OpenAI Codex**, **OpenCode**, and **Google Antigravity CLI**) inside isolated Docker containers while persisting authentication, configs, profiles, and session history cleanly on your host — managed from a cross-platform Rust CLI and interactive 4-tab `ratatui` TUI.

- [Why AI CLI in Docker?](WHY.md) — security model, host hygiene, and architecture rationale.
- [Changelog](CHANGELOG.md) — full feature history.

> **Looking for the legacy shell version?**
> The former Bash/Zsh (`activate.sh`, `ai-docker.sh`) and PowerShell (`activate.ps1`, `ai-docker.ps1`) scripts have been superseded by the cross-platform Rust CLI & TUI and removed from `master`. They remain permanently available on the [`shell_flavour`](https://github.com/vladborovtsov/ai-cli-in-docker/tree/shell_flavour) tag:
> ```bash
> git checkout shell_flavour
> ```
> All existing `~/.ai-docker-profiles/` directories, recent projects, SSH settings, and running containers are **fully compatible** with the Rust `ai-docker` CLI — see [Migrating from `activate.sh` / `activate.ps1`](#migrating-from-activatesh--activateps1).

---

## Supported AI CLIs & Docker Images

Each container starts a pre-configured `tmux` workspace (AI CLI, two extra shells, `lazygit`, and `htop`) with `git >= 2.45` (reftable support), `gh` (GitHub CLI), `uv`/`uvx`, `jq`, and `bat` preinstalled:

| Tool | Dockerfile | Image Name | Notes |
| --- | --- | --- | --- |
| **Claude Code** | `Dockerfile.claude` | `my-claude-image` | Supports **Standard** (`claude`), **Auto** (`claude-auto`), and **Dangerous** (`claude-dangerous`, using `docker/mock_uid.c` `LD_PRELOAD` root bypass). Exports `CLAUDE_CODE_RETRY_WATCHDOG=1` and `CLAUDE_CODE_MAX_RETRIES=9999`. |
| **Antigravity CLI** | `Dockerfile.antigravity` | `my-antigravity-image` | Based on `ubuntu:24.04` with Google Antigravity CLI (`agy`). |
| **OpenAI Codex** | `Dockerfile.codex` | `my-codex-image` | Based on `ghcr.io/openai/codex-universal` with `@openai/codex`. |
| **OpenCode** | `Dockerfile.opencode` | `my-opencode-image` | Based on `ubuntu:24.04` with Node.js LTS and `opencode-ai`. |

---

## Prerequisites

- **Docker** installed and running (Docker Desktop on macOS/Windows, or Docker Engine on Linux).
- **Rust & Cargo** (`rustup`) on your host to install the `ai-docker` binary — *or* Docker alone on Linux for a containerized build (see Option C below).

---

## Installation

### Option A: Install from a Cloned Repository (Recommended)

Cloning the repository gives `ai-docker` immediate access to `Dockerfile.*`, `scripts/`, and `docker/mock_uid.c` for building and rebuilding images:

```bash
git clone https://github.com/vladborovtsov/ai-cli-in-docker.git
cd ai-cli-in-docker
cargo install --path .
```

Because `ai-docker` records the compile-time repository path, `ai-docker build` and the TUI build modal (`b`) will automatically locate your Dockerfiles from any working directory.

### Option B: Install Directly from Git URL

```bash
cargo install --git https://github.com/vladborovtsov/ai-cli-in-docker.git
```

> **Note on building Docker images after `--git` install:** `ai-docker build` auto-discovers Dockerfiles in priority order: `--repo-dir <path>` → `AI_DOCKER_REPO_DIR` env var → saved `~/.ai-docker-profiles/repo-dir` → ancestors of current working directory → ancestors of executable → Cargo's compile-time checkout directory. If you clear Cargo's git checkout cache or prefer building from a local clone, pass `--repo-dir /path/to/ai-cli-in-docker` once (which saves it to `~/.ai-docker-profiles/repo-dir`) or set `AI_DOCKER_REPO_DIR`.

### Option C: Containerized Build (Linux Hosts Without Local Rust)

If you are on Linux and do not want to install Rust on the host, compile the release binary inside `rust:1-slim` and copy it onto your `PATH`:

```bash
git clone https://github.com/vladborovtsov/ai-cli-in-docker.git
cd ai-cli-in-docker

docker run --rm \
  -v "$(pwd):/workspace" \
  -v ai-docker-cargo-cache:/usr/local/cargo/registry \
  -v ai-docker-cargo-target:/workspace/target \
  -w /workspace \
  rust:1-slim \
  bash -euo pipefail -c 'cargo build --release --locked && cp target/release/ai-docker /workspace/ai-docker'

sudo install -m 0755 ./ai-docker /usr/local/bin/ai-docker
rm -f ./ai-docker
```

*(Because Linux Docker containers produce Linux ELF binaries, macOS and Windows hosts should use Option A, Option B, or Option D with a native Rust toolchain installed via [rustup.rs](https://rustup.rs/).)*

### Option D: Run Directly from a Cloned Repo via Shell Alias

If you prefer not to install a binary into `~/.cargo/bin` and want `ai-docker` to rebuild automatically after `git pull` or local edits, add an alias pointing at the repository's `Cargo.toml`:

- **Bash / Zsh (`~/.bashrc` or `~/.zshrc`)**:
  ```bash
  alias ai-docker='cargo run --release --quiet --manifest-path /absolute/path/to/ai-cli-in-docker/Cargo.toml --'
  ```
- **Windows PowerShell (`$PROFILE`)**:
  ```powershell
  function ai-docker { cargo run --release --quiet --manifest-path "C:\absolute\path\to\ai-cli-in-docker\Cargo.toml" -- @args }
  ```

`--manifest-path` keeps your current shell directory as the active workspace, `--quiet` suppresses Cargo build messages before the TUI or `--json` output, and `--` ensures flags like `--tab sessions` or `--help` are passed to `ai-docker` rather than `cargo`.

To eliminate Cargo's brief startup check while still keeping the binary inside the repo folder, build once (`cargo build --release`) and alias the compiled binary directly:
- **Bash / Zsh**: `alias ai-docker='/absolute/path/to/ai-cli-in-docker/target/release/ai-docker'`
- **Windows PowerShell**: `function ai-docker { & "C:\absolute\path\to\ai-cli-in-docker\target\release\ai-docker.exe" @args }`

### Verify Installation & `PATH`

If you installed via `cargo install` (Options A & B), ensure Cargo's `bin` directory is on your `PATH`:
- **macOS / Linux**: `export PATH="$HOME/.cargo/bin:$PATH"` (in `~/.zshrc` or `~/.bashrc`)
- **Windows (PowerShell)**: `%USERPROFILE%\.cargo\bin` (added automatically by `rustup`)

Verify installation:

```bash
ai-docker --version
```

---

## Quick Start

1. **Build one or all Docker images** (from CLI or by pressing `b` inside the TUI):
   ```bash
   ai-docker build all
   # Or build a single image:
   ai-docker build claude
   ```
2. **(Optional) Install real-time lifecycle hooks** for `[PERM!]` / `[TOOL]` / `[READY]` badges and notifications across all 4 AI CLIs (non-destructive — preserves your existing tool configs):
   ```bash
   ai-docker hooks install --all
   ```
3. **Launch the interactive TUI** in any project directory:
   ```bash
   cd /path/to/your/project
   ai-docker
   ```

---

## Interactive 4-Tab TUI

Running `ai-docker` opens a 4-tab `ratatui` workspace (press `?` or `F1` at any time for the built-in scrollable Keyboard Shortcuts Help modal):

### Tab 1 · Launch
- Unified workspace setup card: change/create workspace folder (`w`, with `Tab` autocomplete and `Ctrl+B` visual directory browser supporting `Ctrl+N` new folder creation), switch/create profile (`p`), toggle per-workspace SSH agent forwarding (`s`), toggle 4-tool lifecycle hooks (`h`), and toggle **Session mode** (`c` / `←` / `→`: `New Session` vs `Continue Most Recent`).
- Launch **Claude Code** (Standard / Auto / Dangerous), **Antigravity CLI**, **OpenAI Codex**, or **OpenCode** directly into an embedded Tab 4 terminal.
- Shows live Docker image status, build date, and relative age (`Built (YYYY-MM-DD · age)`), plus running containers.

### Tab 2 · AI Sessions
- Aggregates historical and live sessions across **all 4 AI CLIs** outside the containers using a read-only background scanner with parse caching:
  - **Claude Code**: `claude-docker-config/projects/**/*.jsonl` + `sessions-index.json` (including `/rename` titles & slugs) + hooks.
  - **OpenAI Codex**: `codex-docker-config/sessions/**/rollout-*.jsonl` + native `hooks.json` / `[hooks.state]`.
  - **OpenCode**: read-only `opencode.db` SQLite queries (with WAL invalidation & legacy JSON fallback) + local JS hook plugin.
  - **Antigravity CLI**: `brain/**/transcript.jsonl` + `cache/conversation_metadata.json` + `cache/last_conversations.json` + hooks.
- Collapsible grouping (`g` cycles `Workspace` / `Profile` / `Tool` / `Flat`; `z` folds/unfolds all), filter stack (`f` status, `t` tool, `p` project scope), and live incremental multi-word `/` search.
- Press `Enter` to attach to a running container or resume a historical session (`A` / `D` for Claude Auto/Dangerous; `w` to **Resume in Another Directory** if a host folder moved or was deleted; `a` to attach; `x` to stop).

### Tab 3 · Workspaces & Profiles
- Collapsible recent project list (`g`: `Profile` / `Parent Dir` / `Flat`) with inline session counts, live right-side **Project Sessions Preview**, and `/` search.
- Press `s` on any project to jump to **Tab 2** pre-scoped to that project.
- Manage isolated profiles (`n` to create, `Enter` to activate) and toggle 4-tool tracking hooks per profile (`H`).

### Tab 4 · Embedded Terminal
- Embeds multiple live `docker exec -it ... tmux attach` sessions directly inside the TUI via `portable-pty` and `vt100` (`10,000`-line host scrollback buffer).
- **3-line terminal tab bar**: directory name (Line 1), conversation name (Line 2), and `[profile] / <tool> · <status>` (Line 3, highlighting green `READY`, amber `PERM!`, etc.).
- **Quick-Switch Modal (`F8` / `Ctrl+Q`)**: jump to tabs `1–9`, inspect branch & status, or press `s` to toggle SSH agent forwarding and restart the container in place at the same slot.
- **Native Bracketed Paste, File Drag-and-Drop & Clipboard Screenshots**:
  - Multiline pastes arrive atomically as bracketed paste (preventing premature Enter submission).
  - Dragging/pasting host file paths rewrites paths inside your workspace to `/workspace/<name>/...` and automatically stages external files (up to `50 MB`) into `/tmp/ai-docker-paste/` via `docker cp`.
  - Pressing `Ctrl+V` (or explicit `F7` / `Ctrl+Alt+V`) extracts system clipboard images into `/tmp/ai-docker-paste/clipboard-*.png` and pastes the container path (passing raw `Ctrl+V` through untouched when no image is on the clipboard).
- **Adaptive Low-CPU Background Sync**: uses lightweight `stat`-gated hook polling while you type in Tab 4 and dirty-gated rendering so idle views consume minimal CPU.

### Global Modals
- **Options (`o`)**: Configure **On-Quit policy** (`Stop & Save` [default — saves `~/.ai-docker-profiles/suspended-sessions.json` and auto-restores on next launch], `Keep Running`, or `Stop (No Restore)`), Tab 1 default launch mode, auto-restore toggles, **Tab 4 sync rate** (`Fast` / `Balanced` / `Low CPU` / `Paused`), recent project limit (`30`–`500`), **Notifications (`n`)**, and immediate actions (`S` Stop/Save & Quit, `R` Restore snapshot, `X` Discard snapshot).
- **Docker Build (`b`)**: Build/rebuild any tool image (or `all`) with streaming logs, `--no-cache` toggle, and cancellation.
- **Help (`?` / `F1`)**: Context-aware scrollable shortcut reference (promotes the active tab first).

---

## TUI Keybindings Reference

### Global & Manager Tabs (`1`–`3`)

| Key | Action |
| --- | --- |
| `1` / `2` / `3` / `4` / `Tab` / `Shift+Tab` | Switch between Launch, AI Sessions, Workspaces, Terminal |
| `?` / `F1` | Open / close Keyboard Shortcuts Help |
| `o` | Open Options modal (quit policy, sync rate, notifications) |
| `b` | Open Docker Build picker or live background build log |
| `r` | Force immediate refresh of containers, images, and sessions |
| `F12` / `Ctrl+\` | Jump to Embedded Terminal (Tab 4) / flip back to Manager |
| `F8` / `Ctrl+Q` | Open Terminal Quick-Switch modal |
| `F9` / `Ctrl+_` | Toggle mouse capture / native text selection (`[SEL MODE]`) |
| `q` / `Ctrl+C` | Quit (applies configured On-Quit suspend/stop policy) |

### Tab 1 · Launch

| Key | Action |
| --- | --- |
| `↑` / `↓` (`k` / `j`) | Select AI CLI tool or setup item |
| `Enter` | Launch selected AI CLI or run setup action |
| `c` / `←` / `→` | Toggle Session mode (`New Session` vs `Continue Most Recent`) |
| `w` | Open / create workspace folder (`Tab` autocomplete, `Ctrl+B` browse, `Ctrl+N` new dir) |
| `p` | Switch or create active profile |
| `s` | Toggle host SSH agent forwarding for active workspace |
| `h` | Install / uninstall 4-tool AI tracking hooks for active profile |

### Tab 2 · AI Sessions

| Key | Action |
| --- | --- |
| `↑` / `↓` (`k` / `j`) | Select session or group header |
| `Enter` | Attach to live container, resume historical session, or toggle group |
| `A` / `D` | Resume Claude session in Auto Mode / Dangerous Mode |
| `a` / `x` | Attach to live container / stop running container |
| `w` | Resume selected session in another host directory |
| `/` | Live incremental multi-word search (`Enter` lock, `Esc` clear) |
| `p` | Scope sessions to selected project (or toggle scope off) |
| `g` | Cycle grouping (`Workspace` / `Profile` / `Tool` / `Flat`) |
| `←` / `→` / `Space` / `z` | Collapse/expand group or fold/unfold all |
| `f` / `t` | Cycle status filter (`All` / `Live` / `Workspace`) / tool filter |
| `h` | Toggle AI tracking hooks for highlighted session's profile |

### Tab 3 · Workspaces & Profiles

| Key | Action |
| --- | --- |
| `↑` / `↓` (`k` / `j`) | Navigate recent projects or profiles |
| `←` / `→` (`h` / `l`) | Switch between Recent Projects and Profiles panes (or fold/expand) |
| `Enter` | Activate highlighted workspace or profile (or toggle group) |
| `s` | Open Tab 2 (AI Sessions) pre-scoped to highlighted project |
| `/` | Live search recent projects (`Enter` lock, `Esc` clear) |
| `g` / `z` | Cycle grouping (`Profile` / `Parent Dir` / `Flat`) / fold all |
| `n` | Create and activate a new profile |
| `H` | Toggle AI tracking hooks for highlighted profile |

### Tab 4 · Embedded Terminal

Plain printable keys (including `?`) and `Ctrl+]` (used by Claude Code) pass straight through to the container PTY. Only the shortcuts below are intercepted by `ai-docker`:

| Key | Action |
| --- | --- |
| `F12` / `Ctrl+\` | Flip between Terminal (Tab 4) and Manager tabs (`1`–`3`) |
| `F1` | Open / close Keyboard Shortcuts Help modal |
| `F8` / `Ctrl+Q` | Open Terminal Quick-Switch (`1`–`9` jump, `s` SSH restart, `?` Help) |
| `F10` / `Ctrl+2` / `Alt+←` / `Ctrl+PgUp` | Previous terminal tab |
| `F11` / `Ctrl+6` / `Alt+→` / `Ctrl+PgDn` | Next terminal tab |
| `Ctrl+Alt+W` | Detach and close active terminal tab (container keeps running) |
| `F9` / `Ctrl+_` | Toggle mouse capture / `[SEL MODE]` for native text selection |
| `Shift+PgUp` / `Shift+PgDn` | Scroll host scrollback buffer (when mouse protocol is off) |
| `Ctrl+V` / `F7` / `Ctrl+Alt+V` | Paste clipboard screenshot into `/tmp/ai-docker-paste/` |
| Drag & Drop / Paste | Rewrite workspace paths or stage host files into `/tmp/ai-docker-paste/` |
| `Ctrl+B d` | Detach inside `tmux` (on an exited tab: `Enter`/`Esc` close, `r` re-attach) |

---

## CLI Subcommands Reference

All core workflows are also scriptable headlessly:

```bash
# Launch TUI (optionally overriding workspace or starting tab)
ai-docker
ai-docker --workspace /path/to/repo --tab sessions

# List and inspect tracked AI sessions
ai-docker sessions
ai-docker sessions --tool codex --profile work
ai-docker sessions --live
ai-docker sessions --json -n 50

# Launch or resume a container directly in your current terminal
ai-docker launch claude
ai-docker launch claude-auto --continue-recent
ai-docker launch claude-dangerous --resume <session-id> --ssh
ai-docker launch codex --resume <session-id>
ai-docker launch opencode --resume <session-id>
ai-docker launch antigravity --resume <conversation-id>
ai-docker launch claude --no-ssh --dry-run

# Attach to a running container's tmux session (by container ID/name or session ID prefix)
ai-docker attach <id-or-session>

# Install, uninstall, or inspect non-destructive lifecycle hooks
ai-docker hooks status
ai-docker hooks install                     # active profile, all 4 tools
ai-docker hooks install --all               # all profiles, all 4 tools
ai-docker hooks install --tool claude --profile work
ai-docker hooks uninstall --all

# List profiles or create/activate a profile
ai-docker profiles
ai-docker profiles work

# Build or rebuild Docker images
ai-docker build claude
ai-docker build all --no-cache
ai-docker build codex --repo-dir /path/to/ai-cli-in-docker
```

---

## Integration & Configuration

### Migrating from `activate.sh` / `activate.ps1`

If you previously sourced the legacy shell helpers in your shell profile, remove the old lines so the `ai-docker` binary on `PATH` is not shadowed by the old shell function:

- **Bash (`~/.bashrc` / `~/.bash_profile`)**: remove the block sourcing `.../activate.sh`
- **Zsh (`~/.zshrc`)**: remove the block sourcing `.../activate.sh`
- **PowerShell (`$PROFILE`)**: remove the line dot-sourcing `...\activate.ps1`

Then open a new terminal (or run `unset -f ai-docker` / restart PowerShell), confirm `which ai-docker` (or `Get-Command ai-docker`) resolves to your Cargo binary (`~/.cargo/bin/ai-docker`), and launch `ai-docker`.

- **Zero data migration needed**: `ai-docker` reads and writes the exact same `~/.ai-docker-profiles/` layout, `~/.ai-docker-active-profile`, `ai-docker-recents`, `project-profiles`, `project-ssh-settings`, and enriches unlabeled containers started by `shell_flavour`.
- **Repository path**: If you move the binary away from your checkout or run `ai-docker build` from another directory, set `AI_DOCKER_REPO_DIR=/path/to/ai-cli-in-docker` or run `ai-docker build <tool> --repo-dir /path/to/ai-cli-in-docker` once (saved to `~/.ai-docker-profiles/repo-dir`).

### Profiles, Storage Layout & Environment Variables

Each profile isolates auth, configs, recents, and tool env files under `~/.ai-docker-profiles/<profile>/`:

- **Claude Code**: `~/.ai-docker-profiles/<profile>/claude-docker-config` → `/root/.claude` (sets `CLAUDE_CONFIG_DIR=/root/.claude` so `.claude.json`, MCP servers, credentials, settings, and sessions persist directly inside the mount without symlinks)
- **Antigravity CLI**: `~/.ai-docker-profiles/<profile>/antigravity-cli-docker-config` → `/root/.gemini`
- **OpenAI Codex**: `~/.ai-docker-profiles/<profile>/codex-docker-config` → `/root/.codex`
- **OpenCode**: `~/.ai-docker-profiles/<profile>/opencode-docker/local` → `/root/.local`, `.../config` → `/root/.config/opencode`, `.../docker-env.env`
- **GitHub CLI (`gh`)**: `~/.ai-docker-profiles/<profile>/gh-docker-config` → `/root/.config/gh` (shared across all 4 tools per profile; auto-seeded from host `~/.config/gh` on first launch if empty)
- **Git Config Sync**: Host `~/.gitconfig` and `~/.config/git/config` are copied into the active profile mount on launch and symlinked to `/root/.gitconfig` and `/root/.config/git/config` inside the container (avoiding macOS VirtioFS single-file bind-mount issues).
- **TUI State**: `~/.ai-docker-profiles/options.json`, `suspended-sessions.json`, `repo-dir`, `project-profiles`, `project-last-tool`, `project-last-used`, and `project-ssh-settings`.

#### Passing Tool Environment Variables (`docker-env.env`)

Add `KEY=VALUE` lines to a tool's `docker-env.env` file (for example, `~/.ai-docker-profiles/<profile>/claude-docker-config/docker-env.env`):

```env
ANTHROPIC_BASE_URL=http://host.docker.internal:1234
ANTHROPIC_AUTH_TOKEN=lm
ANTHROPIC_MODEL=mlx-community/qwen3.5-9b
```

#### Host Environment Overrides

| Variable | Effect |
| --- | --- |
| `AI_DOCKER_PROFILE` | Override active profile name for the current shell |
| `AI_DOCKER_ENABLE_SSH_AGENT` | `1`/`true`/`yes` or `0`/`false`/`no` — overrides per-project SSH agent setting |
| `AI_DOCKER_MAX_RECENTS` | Override recent project history limit (default: `100`, also configurable in `o` Options) |
| `AI_DOCKER_REPO_DIR` | Path to repository containing `Dockerfile.<tool>` for `ai-docker build` |
| `AI_DOCKER_HOME` | Override home directory where `.ai-docker-profiles` is stored |
| `AI_DOCKER_NTFY_TOKEN` | Bearer token fallback for `ntfy.sh` push notifications |
| `AI_DOCKER_TERM_TITLE_ENABLE` | Set to `0` to disable terminal window/tab title updates on `ai-docker launch` |

### Real-Time Lifecycle Hooks (All 4 Tools)

Running `ai-docker hooks install` (or pressing `h` on Tab 1 / `H` on Tab 3) non-destructively installs status hooks that write lightweight JSON files into each tool's mounted `ai-docker-status/` directory, powering real-time `[PERM!]`, `[TOOL]`, `[THINK]`, and `[READY]` badges and notifications:

- **Claude Code**: merges hook entries into `claude-docker-config/settings.json` (preserving user hooks).
- **OpenAI Codex**: installs native `hooks.json` and enables `[hooks.state]` in `config.toml`.
- **OpenCode**: installs a zero-dependency ES module plugin at `opencode-docker/config/plugins/ai-docker-hook.js`.
- **Antigravity CLI**: merges hook entries into `antigravity-cli-docker-config/config/hooks.json`.

Remove hooks cleanly at any time with `ai-docker hooks uninstall --all`.

### Per-Project Selective SSH Agent Forwarding

- **Disabled by default** for every workspace to preserve container isolation — private keys are never copied into containers.
- Toggle per workspace on Tab 1 (`s`), in the Tab 4 Quick-Switch modal (`F8` / `Ctrl+Q` → `s`, which cleanly restarts the container in place with the resumed session), or per command (`ai-docker launch <tool> --ssh` / `--no-ssh`).
- Status is always visible in the bottom-right footer as `[SSH: ON]` or `[SSH: OFF]`.
- Uses `/run/host-services/ssh-auth.sock` on macOS / Docker Desktop and `$SSH_AUTH_SOCK` on Linux.

### Workspace Autoexec Script (`.ai-docker/autoexec.sh`)

If your workspace contains `.ai-docker/autoexec.sh`, the container runs it automatically before starting the AI CLI. Because containers are ephemeral, projects can use this to install extra packages (`apt-install`), prepare virtual environments, or start local services:

```bash
#!/usr/bin/env bash
set -euo pipefail

echo "==> Setting up project container dependencies..."
apt-install -y jq ripgrep
```

### Multi-Channel Notifications & `ntfy.sh`

Open **Options → Notifications (`o` → `n`)** to enable alerts on live **Permission Requested (`[PERM!]`)** and **Agent Ready** transitions across all 4 tools:

- **Native OS Desktop**: `osascript` (macOS), `notify-send` (Linux), or PowerShell Toast (Windows).
- **Terminal Escape (`OSC 9` / `OSC 777`)**: inline terminal banner + Dock/taskbar badge (supported by iTerm2, Ghostty, WezTerm, Kitty, Windows Terminal, etc.).
- **Terminal Bell (`\x07`)**: audible/visual bell.
- **`ntfy.sh` HTTP Push**: async push to `https://ntfy.sh` or a self-hosted server via `curl`, with configurable Topic, Title prefix, and Bearer token (or `AI_DOCKER_NTFY_TOKEN`).
- Supports `Always` / `Smart` / `Background` focus policies, sound toggle, cooldown (`0s`–`60s`), and an in-modal **Send Test Notification (`t`)** check.

### Terminal Emulator Tuning & Tips

- **iTerm2 (macOS) Option key**: All primary shortcuts (`F1`, `F7`–`F12`, `Ctrl+\`, `Ctrl+Q`, `Ctrl+_`, `Ctrl+2`, `Ctrl+6`) work out of the box without CSI-u. If you also want `Alt+←` / `Alt+→` tab cycling in iTerm2, set *Settings → Profiles → Keys → Left Option Key* to **Esc+**.
- **Claude Code `Ctrl+]`**: `ai-docker` intentionally never intercepts `Ctrl+]` in Tab 4 so Claude Code's native bindings work unmodified.
- **Selecting & copying text in Tab 4**: Dragging with the mouse (or double/triple-clicking) in `tmux`, Claude Code, OpenCode, or plain shells automatically copies the selected text to your host pasteboard via **OSC 52** (and a built-in `vt100` selection fallback when mouse tracking is off), flashing a brief `[COPIED ...]` badge in the Tab 4 top bar. Press `F9` or `Ctrl+_` to toggle **`[SEL MODE]`** whenever you prefer host-terminal native selection (or hold your terminal's mouse-bypass modifier, e.g. `Option` in iTerm2 / `Fn` in Terminal.app / `Shift` in Linux terminals).
- **Clipboard screenshot paste (`Ctrl+V` / `F7`)**:
  - **macOS**: uses built-in `osascript` (no extra packages).
  - **Windows**: uses built-in PowerShell `System.Windows.Forms` (no extra packages).
  - **Linux**: requires `wl-paste` (Wayland) or `xclip` (X11).
- **Multiline prompts**: Press `Ctrl+J` inside `agy`, `codex`, or `opencode` to insert a newline without submitting.

### Container `tmux` Layout & Basics

Each container opens a `tmux` session named after the mounted workspace (overridable with `TMUX_SESSION`) with 5 windows:
1. AI CLI (`claude`, `agy`, `codex`, or `opencode` — keeps a login shell open if the CLI exits)
2. `shell`
3. `shell`
4. `lazygit`
5. `htop`

Common `tmux` bindings inside the container:
- Switch windows: `Ctrl-b` then `n` / `p`, `1`–`5`, or `w` (list)
- New / rename / close window: `Ctrl-b c`, `Ctrl-b ,`, `Ctrl-b &` (or `exit`)
- Detach from `tmux`: `Ctrl-b d`
- Kill all `tmux` sessions and exit container: `Ctrl-b Q` (prompts for confirmation)
- Customize left status length: set `TMUX_STATUS_LEFT_LENGTH=80` (e.g. in `docker-env.env`)

---

## Development & Running Tests

All automated checks run inside Docker (`rust:1-slim`) using isolated Linux Cargo volumes so host toolchains or macOS/Windows `target/` binaries are never touched.

### Local Containerized Test Runners

- **macOS / Linux**:
  ```bash
  ./run-tests.sh           # Runs cargo fmt --check, cargo clippy -D warnings, cargo test
  ./run-tests.sh --images  # Also builds & verifies all 4 AI CLI Docker images
  ```
- **Windows (PowerShell)**:
  ```powershell
  .\run-tests.ps1          # Runs cargo fmt --check, cargo clippy -D warnings, cargo test
  .\run-tests.ps1 -Images  # Also builds & verifies all 4 AI CLI Docker images
  ```

Or run `cargo test` directly in Docker:

```bash
docker run --rm \
  -v "$(pwd):/workspace" \
  -v ai-docker-cargo-cache:/usr/local/cargo/registry \
  -v ai-docker-cargo-target:/workspace/target \
  -w /workspace \
  rust:1-slim cargo test --locked
```

### CI/CD Pipeline

On every push and pull request to `main` / `master`, GitHub Actions (`.github/workflows/test.yml`) runs:
1. **Format & Clippy** (`ubuntu-latest`): `cargo fmt --all -- --check` and `cargo clippy --all-targets -- -D warnings`.
2. **Cross-Platform Test Matrix** (`ubuntu-latest`, `macos-latest`, `windows-latest`): `cargo test --locked` covering unit tests, TUI `ratatui::TestBackend` renders, zero-conflict keybinding invariants, and end-to-end CLI integration tests (`tests/cli_integration.rs`).
