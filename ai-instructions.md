# AI Agent Guidelines for ai-cli-in-docker

This repository provides the cross-platform `ai-docker` Rust CLI & 4-tab `ratatui` TUI (`cli/`) alongside shell wrapper scripts (`ai-docker.sh` / `activate.sh` for Unix/Mac, and `ai-docker.ps1` / `activate.ps1` for Windows/PowerShell) to run CLI-based AI tools inside Docker containers.

## 1. Agent Command Execution Restrictions (Container-Only Execution)
- **Run Commands Inside Containers**: When the user asks the agent to run, test, or verify code changes, the agent must never execute execution/verification commands directly on the host machine. Instead, any execution must be run inside a Docker container (e.g., via `docker run` or using the repository's containerized test scripts like `./run-tests.sh`) to avoid bloating the host system and potential damage.
- **Exceptions (Host Allowed)**: The agent does NOT need to use containers for non-executing tasks such as reading/writing code files, git operations (e.g., `git status`, `git diff`), or navigating the workspace directory.

## 2. PowerShell Script Requirements (ai-docker.ps1 / activate.ps1)
- **UTF-8 with BOM**: Always write and save `.ps1` files using UTF-8 with BOM encoding (or UTF-16 LE). Without the BOM, Windows PowerShell (v5.1) will fail to parse Unicode characters (like borders `─` or emojis) and throw fatal parser/syntax errors.
- **Interactive Menus**:
  - The menu must dynamically scale its layout boundaries based on the terminal width, clamped between **40 and 76 columns** (`$cols = [Math]::Max(40, [Math]::Min(76, $Host.UI.RawUI.WindowSize.Width))`).
  - Active workspace paths printed in the header must be dynamically truncated (using standard `...` truncation) to prevent wrapping onto the next line and breaking the TUI box layout.
  - Interactive selection loops must exit cleanly on `0`, `q`, or `Q`. Never allow an infinite loop on unexpected keys or missing TTY inputs.

## 3. Docker & Platform Testing Constraints
- **Apple Silicon macOS Warning**: Running PowerShell images (`mcr.microsoft.com/powershell`) or .NET images (`mcr.microsoft.com/dotnet/sdk`) under Docker on Apple Silicon Mac hosts triggers QEMU emulation (due to 32-bit ARM or x86_64 image formats) and causes a fatal crash: `qemu: uncaught target signal 6 (Aborted) - core dumped`.
- **PowerShell Verification on Mac**: To verify PowerShell scripts natively on macOS, use native PowerShell Core (`brew install --cask powershell`) rather than Docker container emulation.

## 4. Cross-Platform & CLI Feature Parity
- Keep Unix/macOS helper scripts (`activate.sh` / `ai-docker.sh`), Windows PowerShell helper scripts (`activate.ps1` / `ai-docker.ps1`), and the Rust CLI (`cli/`) functionally aligned on shared profile paths, container labels, and mount conventions.
- Preserve backward compatibility with existing `~/.ai-docker-profiles/` layouts, KV files (`ai-docker-recents`, `project-profiles`, `project-ssh-settings`), and unlabeled containers started via shell scripts.
- Maintain 4-tool parity (`claude`, `codex`, `opencode`, `antigravity`) across session scanners and non-destructive lifecycle hook installers (`cli/src/hooks.rs` preserving user configs and writing `ai-docker-status/*.json`).

## 5. Rust CLI & TUI (`cli/`) Guidelines
- **Containerized Rust Tests**: Run `cargo test` inside `rust:1-slim` with a dedicated Linux target volume so container builds do not collide with host macOS `cli/target/` binaries (which breaks `tests/cli_integration.rs`):
  ```bash
  docker run --rm \
    -v "$(pwd):/workspace" \
    -v ai-docker-cargo-cache:/usr/local/cargo/registry \
    -v ai-docker-cargo-target:/workspace/cli/target \
    -w /workspace/cli \
    rust:1-slim cargo test
  ```
- **Single-Source-of-Truth TUI Keybindings (`cli/src/tui/keybindings.rs`)**: Declare new or changed TUI shortcuts (tabs, global navigation, and quick-action modals) in `cli/src/tui/keybindings.rs` rather than raw `KeyCode` arms in `mod.rs` or hardcoded strings in `help.rs` / `views.rs`. This keeps input dispatch, the `?` / `F1` Help modal, footer hints, and the zero-conflict test (`all_binding_tables_have_zero_shadowed_or_conflicting_keys`) automatically in sync.
- **Tab 4 PTY Safety & Width-Aware Footers**:
  - On active Tab 4 (`Terminal`), never intercept plain printable characters (such as bare `?`) — keep them passed through to the container PTY and restrict intercepts to `TERMINAL_BINDINGS` (e.g., `F1`, `F8`/`Ctrl+Q`, `F12`/`Ctrl+\`, `F9`/`Ctrl+_`).
  - Never intercept `Ctrl+]` (or raw `0x1D` / `Ctrl+5`, which `crossterm` decodes identically without CSI-u) — Claude Code CLI requires `Ctrl+]` in Tab 4. Avoid making `Ctrl+Alt+<char>` or ``Ctrl+` `` primary shortcuts, as default macOS iTerm2 requires `Esc+` for `Option` chords and drops `Ctrl` on `` ` `` without CSI-u.
  - Pack Manager, Tab 4, and modal footers via `fit_footer_segments` so essential hints (`?: Help`, `F1: Help`, `q: Quit`, `[SSH: ON/OFF]`) never clip on 80–120 column terminals.
  - Cover new TUI views/modals with `ratatui::backend::TestBackend` render tests across standard and narrow viewports (e.g., `80x24`, `50x14`).

## 6. Changelog Maintenance (`CHANGELOG.md`)
- **Update on User-Facing Changes**: Whenever implementing new features, CLI/TUI commands, hotkeys, configuration options, or bugfixes compared to the base branch (`master`), update `CHANGELOG.md` under `## [Unreleased]` before finishing or committing.
- **Keep Entries User- & PR-Ready**: Group entries cleanly by feature area for end users and PR notes, folding refinements to unreleased work into the corresponding feature entry rather than listing internal follow-up fixes separately.
