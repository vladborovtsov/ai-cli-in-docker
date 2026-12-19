﻿﻿param(
    [switch]$Images,
    [switch]$ImagesOnly,
    [switch]$NoCache
)

# Local Docker Test Runner for Windows / PowerShell
$ErrorActionPreference = "Stop"

# Ensure we are in the repository root
$scriptPath = $MyInvocation.MyCommand.Path
if ($scriptPath) {
    $repoDir = Split-Path -Parent $scriptPath
    Set-Location $repoDir
}

$runRust = -not $ImagesOnly
$runImages = $Images -or $ImagesOnly

Write-Host "==============================================" -ForegroundColor Cyan
Write-Host "   Running Local Docker Test Runner (pwsh)   " -ForegroundColor Cyan
Write-Host "==============================================" -ForegroundColor Cyan

if ($runRust) {
    Write-Host "`n1. Running Containerized Rust Checks (fmt, clippy, test)..." -ForegroundColor Yellow
    $rustCmd = @'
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
'@ -replace "`r`n", "`n"

    docker run --rm `
        -v "${pwd}:/workspace" `
        -v "ai-docker-cargo-cache:/usr/local/cargo/registry" `
        -v "ai-docker-cargo-target:/workspace/target" `
        -w /workspace `
        rust:1-slim `
        bash -euo pipefail -c $rustCmd
    if ($LASTEXITCODE -ne 0) {
        throw "Containerized Rust checks failed with exit code $LASTEXITCODE"
    }
}

if ($runImages) {
    Write-Host "`n2. Building & Verifying Docker Images..." -ForegroundColor Yellow
    $tools = @('claude', 'antigravity', 'codex', 'opencode')
    foreach ($tool in $tools) {
        Write-Host "`n   -> Building image for: $tool..." -ForegroundColor Cyan
        $buildArgs = @('build', '--pull')
        if ($NoCache) {
            $buildArgs += '--no-cache'
        }
        $buildArgs += @('-f', "Dockerfile.$tool", '-t', "my-$tool-image", '.')
        & docker @buildArgs
        if ($LASTEXITCODE -ne 0) {
            throw "Docker build failed for $tool with exit code $LASTEXITCODE"
        }

        Write-Host "   -> Running container verify script..." -ForegroundColor Cyan
        docker run --rm `
            -v "${pwd}:/workspace" `
            -w /workspace `
            "my-$tool-image" `
            /workspace/tests/verify_container.sh $tool
        if ($LASTEXITCODE -ne 0) {
            throw "Container verification failed for $tool with exit code $LASTEXITCODE"
        }
    }
} else {
    Write-Host "`n(Skipping Docker image builds; pass -Images to also build & verify all 4 AI CLI images.)" -ForegroundColor DarkGray
}

Write-Host "`n==============================================" -ForegroundColor Green
Write-Host "✔ All requested checks passed successfully!" -ForegroundColor Green
Write-Host "==============================================" -ForegroundColor Green
