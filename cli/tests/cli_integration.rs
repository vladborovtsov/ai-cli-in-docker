use serde_json::{json, Value};
use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_ai-docker"))
}

#[test]
fn end_to_end_cli_profiles_hooks_sessions_and_dry_run_launch() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let ws = home.join("IdeaProjects").join("sample-repo");
    fs::create_dir_all(&ws).unwrap();

    // 1. Create and activate profile 'work'
    let out = bin()
        .env("HOME", home)
        .args(["--workspace", ws.to_str().unwrap(), "profiles", "work"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));

    // 2. Install Claude tracking hooks for 'work'
    let out = bin()
        .env("HOME", home)
        .args(["hooks", "install", "--profile", "work"])
        .output()
        .unwrap();
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));

    let status_out = bin()
        .env("HOME", home)
        .args(["hooks", "status"])
        .output()
        .unwrap();
    let status_text = String::from_utf8_lossy(&status_out.stdout);
    assert!(status_text.contains("work"));
    assert!(status_text.contains("Installed"));

    // 3. Seed a synthetic Claude Code session JSONL transcript under profile 'work'
    let proj_dir = home
        .join(".ai-docker-profiles")
        .join("work")
        .join("claude-docker-config")
        .join("projects")
        .join("-workspace-IdeaProjects-sample-repo");
    fs::create_dir_all(&proj_dir).unwrap();

    let transcript = [
        json!({
            "type": "user",
            "sessionId": "sess-42",
            "slug": "bright-velvet-falcon",
            "cwd": "/workspace/IdeaProjects-sample-repo",
            "gitBranch": "main",
            "timestamp": "2026-12-11T07:30:00Z",
            "message": { "role": "user", "content": "Add Rust session tracking" }
        })
        .to_string(),
        json!({
            "type": "custom-title",
            "sessionId": "sess-42",
            "customTitle": "Rust Tracker Migration"
        })
        .to_string(),
        json!({
            "type": "assistant",
            "sessionId": "sess-42",
            "timestamp": "2026-12-11T07:30:10Z",
            "message": {
                "id": "msg_42",
                "role": "assistant",
                "stop_reason": "end_turn",
                "usage": { "input_tokens": 1200, "output_tokens": 350, "cache_read_input_tokens": 400 },
                "content": [{ "type": "text", "text": "Implemented session tracking." }]
            }
        })
        .to_string(),
    ]
    .join("\n");
    fs::write(proj_dir.join("sess-42.jsonl"), format!("{transcript}\n")).unwrap();

    // Verify `ai-docker sessions --json`
    let sess_out = bin()
        .env("HOME", home)
        .args(["sessions", "--profile", "work", "--json"])
        .output()
        .unwrap();
    assert!(sess_out.status.success(), "stderr: {}", String::from_utf8_lossy(&sess_out.stderr));

    let parsed: Vec<Value> = serde_json::from_slice(&sess_out.stdout).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0]["session_id"], "sess-42");
    assert_eq!(parsed[0]["custom_title"], "Rust Tracker Migration");
    assert_eq!(parsed[0]["slug"], "bright-velvet-falcon");
    assert_eq!(parsed[0]["profile"], "work");
    assert_eq!(parsed[0]["workspace_name"], "IdeaProjects-sample-repo");
    assert_eq!(parsed[0]["git_branch"], "main");
    assert_eq!(parsed[0]["tokens"]["input_tokens"], 1200);
    assert_eq!(parsed[0]["tokens"]["output_tokens"], 350);

    // Verify 2-line output shows full workspace path and session name without truncation
    let table_out = bin()
        .env("HOME", home)
        .args(["sessions", "--profile", "work"])
        .output()
        .unwrap();
    assert!(table_out.status.success());
    let table_text = String::from_utf8_lossy(&table_out.stdout);
    assert!(table_text.contains("~/IdeaProjects/sample-repo"));
    assert!(table_text.contains("Rust Tracker Migration"));
    assert!(table_text.contains("Add Rust session tracking"));

    // 4. Verify `ai-docker launch claude-auto --resume sess-42 --ssh --dry-run`
    let launch_out = bin()
        .env("HOME", home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "launch",
            "claude-auto",
            "--resume",
            "sess-42",
            "--ssh",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(launch_out.status.success(), "stderr: {}", String::from_utf8_lossy(&launch_out.stderr));
    let cmd_str = String::from_utf8_lossy(&launch_out.stdout);
    assert!(cmd_str.contains("ai-docker.managed=true"));
    assert!(cmd_str.contains("ai-docker.profile=work"));
    assert!(cmd_str.contains("ai-docker.session-id=sess-42"));
    assert!(cmd_str.contains("claude --permission-mode auto --resume 'sess-42'"));
    assert!(cmd_str.contains("SSH_AUTH_SOCK="));

    // 5. Uninstall hooks cleanly
    let uninstall_out = bin()
        .env("HOME", home)
        .args(["hooks", "uninstall", "--profile", "work"])
        .output()
        .unwrap();
    assert!(uninstall_out.status.success());
}
