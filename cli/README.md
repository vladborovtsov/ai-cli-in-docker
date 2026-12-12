# `ai-docker` Rust Prototype (`cli/`)

Cross-platform CLI & `ratatui` TUI prototype for `ai-cli-in-docker`, featuring **external Claude Code session tracking** via JSONL transcript parsing, Docker container correlation, and optional Claude Code lifecycle hooks.

## Features
- **Backward-compatible** with existing `~/.ai-docker-profiles/` profiles, recents, project mappings, and SSH agent toggles.
- **External Claude Session Tracking**:
  - Parses `~/.ai-docker-profiles/<profile>/claude-docker-config/projects/**/*.jsonl` live from the host (zero container modification required).
  - Correlates running Docker containers (both newly labeled containers and legacy containers launched via `activate.sh`/`activate.ps1`).
  - Optional non-destructive Claude Code lifecycle hooks (`ai-docker hooks install`) for exact real-time `WaitingPermission`, `RunningTool`, `Thinking`, `WaitingForInput`, and `Ended` states.
- **Interactive 3-Tab TUI (`ratatui`)**:
  1. **Launch**: Quick launch for Claude (Standard / Auto / Dangerous), Antigravity, Codex, OpenCode, SSH toggle, hook toggle, image status, and running containers.
  2. **Claude Sessions**: Auto-refreshing (1.5s) table + turn inspector; press `Enter`/`A`/`D` to resume any session (`claude --resume <id>`), `a` to attach to a running container's `tmux`, `x` to stop, `f` to filter, `h` to toggle hooks.
  3. **Workspaces & Profiles**: Switch recent workspaces, switch profiles, or press `n` to create a new profile.

## Quick Commands

```bash
# Interactive TUI (default tab: Launch)
ai-docker

# Jump straight to the live Claude session tracker TUI
ai-docker --tab sessions

# Headless session listing (table or JSON)
ai-docker sessions
ai-docker sessions --live
ai-docker sessions --json

# Enable real-time Claude Code lifecycle hooks (preserves existing settings.json hooks)
ai-docker hooks install          # active profile
ai-docker hooks install --all    # all profiles
ai-docker hooks status

# Launch or resume a specific Claude session
ai-docker launch claude --resume <session-id>
ai-docker launch claude-auto --dry-run

# Attach to a running container's tmux by container ID, name, or Claude session ID prefix
ai-docker attach <id-or-session>
```

## Building & Testing in Docker

```bash
# Run unit tests inside a Rust container (no host Rust toolchain required)
docker run --rm \
  -v "$(pwd):/workspace" \
  -v ai-docker-cargo-cache:/usr/local/cargo/registry \
  -w /workspace/cli \
  rust:1-slim cargo test

# Build natively on your host (if Rust/Cargo is installed)
cd cli && cargo build --release
```
