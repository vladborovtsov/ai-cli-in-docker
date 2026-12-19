#!/usr/bin/env bash
set -euo pipefail

# Ensure we are in the repository root
cd "$(dirname "$0")"

RUN_RUST=true
RUN_IMAGES=false
NO_CACHE=false

usage() {
  cat <<'EOF'
Usage: ./run-tests.sh [OPTIONS]

Runs containerized Rust lint, format, and unit/integration tests inside
rust:1-slim (no local Rust toolchain required). Optionally builds and verifies
all four AI CLI Docker images.

Options:
  --images, --all   Also build and verify claude, antigravity, codex, opencode images
  --images-only     Skip Rust tests and only build/verify the Docker images
  --no-cache        Pass --no-cache when building Docker images
  -h, --help        Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --images|--all)
      RUN_IMAGES=true
      ;;
    --images-only)
      RUN_RUST=false
      RUN_IMAGES=true
      ;;
    --no-cache)
      NO_CACHE=true
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
  shift
done

echo "=============================================="
echo "   Running Local Docker Test Runner (Bash)   "
echo "=============================================="

if [[ "$RUN_RUST" == "true" ]]; then
  echo -e "\n1. Running Containerized Rust Checks (fmt, clippy, test)..."
  docker run --rm \
    -v "$(pwd):/workspace" \
    -v ai-docker-cargo-cache:/usr/local/cargo/registry \
    -v ai-docker-cargo-target:/workspace/target \
    -w /workspace \
    rust:1-slim \
    bash -euo pipefail -c '
      if ! cargo fmt --version >/dev/null 2>&1 || ! cargo clippy --version >/dev/null 2>&1; then
        echo "   -> installing rustfmt & clippy components"
        rustup component add rustfmt clippy >/dev/null
      fi
      echo "   -> cargo fmt --all -- --check"
      cargo fmt --all -- --check
      echo "   -> cargo clippy --all-targets -- -D warnings"
      cargo clippy --all-targets -- -D warnings
      echo "   -> cargo test --locked"
      cargo test --locked
    '
fi

if [[ "$RUN_IMAGES" == "true" ]]; then
  echo -e "\n2. Building & Verifying Docker Images..."
  build_args=(--pull)
  if [[ "$NO_CACHE" == "true" ]]; then
    build_args+=(--no-cache)
  fi

  for tool in claude antigravity codex opencode; do
    echo -e "\n   -> Building image for: ${tool}..."
    docker build "${build_args[@]}" -f "Dockerfile.${tool}" -t "my-${tool}-image" .

    echo "   -> Running container verify script..."
    docker run --rm \
      -v "$(pwd):/workspace" \
      -w /workspace \
      "my-${tool}-image" \
      /workspace/tests/verify_container.sh "$tool"
  done
else
  echo -e "\n(Skipping Docker image builds; pass --images to also build & verify all 4 AI CLI images.)"
fi

echo -e "\n=============================================="
echo "✔ All requested checks passed successfully!"
echo "=============================================="
