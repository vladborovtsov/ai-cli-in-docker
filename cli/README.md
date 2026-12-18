# `ai-docker` Rust Prototype (`cli/`)

Cross-platform CLI & `ratatui` TUI prototype for `ai-cli-in-docker`, featuring **external multi-tool AI session tracking** across Claude Code, OpenAI Codex, OpenCode, and Antigravity CLI.

## Features
- **Backward-compatible** with existing `~/.ai-docker-profiles/` profiles, recents, project mappings, and SSH agent toggles.
- **External AI Session Tracking (All 4 Tools)**:
  - **Claude Code**: Parses `claude-docker-config/projects/**/*.jsonl` + `sessions-index.json` (including custom `/rename` titles & slugs) + optional non-destructive lifecycle hooks (`ai-docker hooks install`) for real-time permission & tool tracking.
  - **OpenAI Codex**: Parses `codex-docker-config/sessions/**/rollout-*.jsonl` (prompts, tool calls, token counts, git branch).
  - **OpenCode**: Reads `opencode-docker/local/share/opencode/opencode.db` (SQLite, read-only) with fallback to legacy `storage/session/` JSON.
  - **Antigravity CLI**: Parses `antigravity-cli-docker-config/antigravity-cli/brain/**/transcript.jsonl` + `cache/last_conversations.json`.
  - **Live Docker Correlation**: Matches running containers (labeled and legacy) and surfaces orphan live containers even before their first transcript flush.
- **Interactive 3-Tab TUI (`ratatui`)**:
  1. **Launch**: Quick launch for Claude (Standard / Auto / Dangerous), Antigravity, Codex, OpenCode, SSH toggle, hook toggle, image status, and running containers.
  2. **AI Sessions**: Auto-refreshing (1.5s) 2-line session list (full workspace path, tool badge, session name, prompt preview) + inspector; press `Enter` to resume/attach (`A`/`D` for Claude Auto/Dangerous), `a` to attach to a running container's `tmux`, `x` to stop, `f` to cycle scope filter, `t` to cycle tool filter, `h` to toggle Claude hooks.
  3. **Workspaces & Profiles**: Switch recent workspaces, switch profiles, or press `n` to create a new profile.

## Quick Commands

```bash
# Interactive TUI (default tab: Launch)
ai-docker

# Jump straight to the live AI session tracker TUI
ai-docker --tab sessions

# Headless session listing (table or JSON)
ai-docker sessions
ai-docker sessions --tool codex
ai-docker sessions --live
ai-docker sessions --json

# Enable real-time Claude Code lifecycle hooks (preserves existing settings.json hooks)
ai-docker hooks install          # active profile
ai-docker hooks install --all    # all profiles
ai-docker hooks status

# Launch or resume a specific session (Claude, Codex, OpenCode, Antigravity)
ai-docker launch claude --resume <session-id>
ai-docker launch codex --resume <session-id>
ai-docker launch opencode --resume <session-id>
ai-docker launch antigravity --resume <conversation-id>

# Attach to a running container's tmux by container ID, name, or session ID prefix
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
