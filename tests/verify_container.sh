#!/usr/bin/env bash
# Sanity check script executed inside the built container to verify dependencies.
set -euo pipefail

TOOL_NAME="${1:-}"

if [ -z "$TOOL_NAME" ]; then
  echo "Error: TOOL_NAME must be specified as first argument (claude, antigravity, codex, opencode)." >&2
  exit 1
fi

echo "=== Verifying Container Setup for: $TOOL_NAME ==="

# Check common terminal utilities
for cmd in git tmux htop lazygit gh uv uvx start-tmux-layout; do
  if command -v "$cmd" >/dev/null 2>&1; then
    echo "✔ Utility '$cmd' is installed and accessible."
  else
    echo "✘ ERROR: Utility '$cmd' is NOT installed or not on PATH!" >&2
    exit 1
  fi
done

echo "✔ uv version: $(uv --version)"
echo "✔ uvx version: $(uvx --version)"

# Verify git version >= 2.45 and reftable ref backend support
git_version=$(git --version | awk '{print $3}')
git_major=$(echo "$git_version" | cut -d. -f1)
git_minor=$(echo "$git_version" | cut -d. -f2)
if [ "$git_major" -gt 2 ] || { [ "$git_major" -eq 2 ] && [ "$git_minor" -ge 45 ]; }; then
  echo "✔ git version $git_version meets minimum requirement (>= 2.45)."
else
  echo "✘ ERROR: git version $git_version is too old (< 2.45; reftable unsupported)!" >&2
  exit 1
fi

tmp_reftable_repo=$(mktemp -d)
trap 'rm -rf "$tmp_reftable_repo"' EXIT
git init --ref-format=reftable "$tmp_reftable_repo" >/dev/null 2>&1
if [ ! -d "$tmp_reftable_repo/.git/reftable" ]; then
  echo "✘ ERROR: git init --ref-format=reftable did not create .git/reftable!" >&2
  exit 1
fi
git -C "$tmp_reftable_repo" config user.name "Verify Bot"
git -C "$tmp_reftable_repo" config user.email "verify@example.com"
git -C "$tmp_reftable_repo" commit --allow-empty -m "reftable test" >/dev/null
git -C "$tmp_reftable_repo" status --short >/dev/null
git -C "$tmp_reftable_repo" branch --show-current >/dev/null
git -C "$tmp_reftable_repo" diff --stat >/dev/null
git -C "$tmp_reftable_repo" stash list >/dev/null
git -C "$tmp_reftable_repo" log -n 1 --oneline >/dev/null
rm -rf "$tmp_reftable_repo"
trap - EXIT
echo "✔ git reftable ref backend verified."

# Validate start-tmux-layout syntax
if bash -n /usr/local/bin/start-tmux-layout; then
  echo "✔ start-tmux-layout bash syntax is valid."
else
  echo "✘ ERROR: start-tmux-layout has syntax errors!" >&2
  exit 1
fi

# Verify the respective AI CLI tool
case "$TOOL_NAME" in
  claude)
    # Check for Claude Code command
    if command -v claude >/dev/null 2>&1; then
      echo "✔ claude CLI command is present."
    else
      echo "✘ ERROR: claude CLI command is NOT present!" >&2
      exit 1
    fi
    ;;
  antigravity)
    if command -v agy >/dev/null 2>&1; then
      echo "✔ agy CLI command is present."
    else
      echo "✘ ERROR: agy CLI command is NOT present!" >&2
      exit 1
    fi
    ;;
  codex)
    if command -v codex >/dev/null 2>&1; then
      echo "✔ codex CLI command is present."
    else
      echo "✘ ERROR: codex CLI command is NOT present!" >&2
      exit 1
    fi
    ;;
  opencode)
    if command -v opencode >/dev/null 2>&1; then
      echo "✔ opencode CLI command is present."
    else
      echo "✘ ERROR: opencode CLI command is NOT present!" >&2
      exit 1
    fi
    ;;
  *)
    echo "✘ ERROR: Unknown tool name: $TOOL_NAME" >&2
    exit 1
    ;;
esac

echo "=== All Container Sanity Checks Passed for $TOOL_NAME ==="
exit 0
