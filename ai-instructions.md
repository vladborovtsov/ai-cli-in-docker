# AI Agent Guidelines for ai-cli-in-docker

This repository provides the cross-platform `ai-docker` Rust CLI & 4-tab `ratatui` TUI (at the repository root: `Cargo.toml`, `src/`, `tests/`) alongside Dockerfiles (`Dockerfile.{claude,antigravity,codex,opencode}`), `scripts/`, and `docker/mock_uid.c` to run CLI-based AI tools inside Docker containers. (The legacy Bash/PowerShell wrapper scripts are archived on the `shell_flavour` git tag.)

## 1. Agent Command Execution Restrictions (Container-Only Execution)
- **Run Commands Inside Containers**: When the user asks the agent to run, test, or verify code changes, the agent must never execute execution/verification commands directly on the host machine. Instead, any execution must be run inside a Docker container (e.g., via `docker run` or using `./run-tests.sh`) to avoid bloating the host system and potential damage.
- **Exceptions (Host Allowed)**: The agent does NOT need to use containers for non-executing tasks such as reading/writing code files, git operations (e.g., `git status`, `git diff`), or navigating the workspace directory.

## 2. PowerShell & Platform Testing Constraints
- **UTF-8 with BOM for `.ps1` Scripts**: Always save `.ps1` files (such as `run-tests.ps1`) using UTF-8 with BOM encoding (or UTF-16 LE) so Windows PowerShell 5.1 parses Unicode characters cleanly.
- **Apple Silicon macOS Warning**: Running PowerShell (`mcr.microsoft.com/powershell`) or .NET (`mcr.microsoft.com/dotnet/sdk`) images under Docker on Apple Silicon Mac hosts triggers QEMU emulation and can crash with `qemu: uncaught target signal 6 (Aborted) - core dumped`.

## 3. Cross-Platform Compatibility & 4-Tool Parity
- Preserve backward compatibility with existing `~/.ai-docker-profiles/` layouts, KV files (`ai-docker-recents`, `project-profiles`, `project-ssh-settings`), and unlabeled legacy containers started via the `shell_flavour` scripts.
- Maintain 4-tool parity (`claude`, `codex`, `opencode`, `antigravity`) across session scanners (`src/sessions/`) and non-destructive lifecycle hook installers (`src/hooks.rs` preserving user configs and writing `ai-docker-status/*.json`).
- Keep Windows CI compatibility intact: resolve home overrides via `AI_DOCKER_HOME` before `dirs::home_dir()` in `ProfileStore::from_env()`, strip Windows verbatim `\\?\` prefixes in `resolve_path()`, normalize display paths after `~/` to `/`, and keep `paste_bridge.rs` backslash-safe on Windows.

## 4. Rust CLI & TUI Guidelines
- **Containerized Rust Verification**: Run `cargo fmt`, `cargo clippy`, and `cargo test` inside `rust:1-slim` with a dedicated Linux target volume so container builds do not collide with host `target/` binaries (which breaks `tests/cli_integration.rs`):
  ```bash
  docker run --rm \
    -v "$(pwd):/workspace" \
    -v ai-docker-cargo-cache:/usr/local/cargo/registry \
    -v ai-docker-cargo-target:/workspace/target \
    -w /workspace \
    rust:1-slim cargo test --locked
  ```
  Or run `./run-tests.sh` (which runs `fmt`, `clippy --all-targets -- -D warnings`, and `cargo test --locked`).
- **Docker Build Context (`.dockerignore`)**: Keep `.dockerignore` allow-listing only `Dockerfile.*`, `scripts/`, and `docker/` so `target/`, `.git/`, and Rust sources are never sent to the Docker daemon. If adding new Dockerfile `COPY`/`ADD` inputs, allow-list them in `.dockerignore`.
- **Single-Source-of-Truth TUI Keybindings (`src/tui/keybindings.rs`)**: Declare new or changed TUI shortcuts (tabs, global navigation, and quick-action modals) in `src/tui/keybindings.rs` rather than raw `KeyCode` arms in `mod.rs` or hardcoded strings in `help.rs` / `views.rs`. This keeps input dispatch, the `?` / `F1` Help modal, footer hints, and the zero-conflict test (`all_binding_tables_have_zero_shadowed_or_conflicting_keys`) automatically in sync.
- **Tab 4 PTY Safety & Width-Aware Footers**:
  - On active Tab 4 (`Terminal`), never intercept plain printable characters (such as bare `?`) — keep them passed through to the container PTY and restrict intercepts to `TERMINAL_BINDINGS` (e.g., `F1`, `F8`/`Ctrl+Q`, `F12`/`Ctrl+\`, `F9`/`Ctrl+_`).
  - Never intercept `Ctrl+]` (or raw `0x1D` / `Ctrl+5`, which `crossterm` decodes identically without CSI-u) — Claude Code CLI requires `Ctrl+]` in Tab 4. Avoid making `Ctrl+Alt+<char>` or ``Ctrl+` `` primary shortcuts, as default macOS iTerm2 requires `Esc+` for `Option` chords and drops `Ctrl` on `` ` `` without CSI-u.
  - Pack Manager, Tab 4, and modal footers via `fit_footer_segments` so essential hints (`?: Help`, `F1: Help`, `q: Quit`, `[SSH: ON/OFF]`) never clip on 80–120 column terminals.
  - Cover new TUI views/modals with `ratatui::backend::TestBackend` render tests across standard and narrow viewports (e.g., `80x24`, `50x14`).

## 5. Changelog Maintenance (`CHANGELOG.md`)
- **Update on User-Facing Changes**: Whenever implementing new features, CLI/TUI commands, hotkeys, configuration options, or bugfixes compared to the base branch (`master`), update `CHANGELOG.md` under `## [Unreleased]` before finishing or committing.
- **Keep Entries User- & PR-Ready**: Group entries cleanly by feature area for end users and PR notes, folding refinements to unreleased work into the corresponding feature entry rather than listing internal follow-up fixes separately.
