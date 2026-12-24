use rusqlite::Connection;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

fn bin_with_home(home: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ai-docker"));
    cmd.env("AI_DOCKER_HOME", home)
        .env("HOME", home)
        .env("USERPROFILE", home);
    cmd
}

#[test]
fn end_to_end_cli_profiles_hooks_sessions_and_dry_run_launch() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let ws = home.join("IdeaProjects").join("sample-repo");
    fs::create_dir_all(&ws).unwrap();

    // 1. Create and activate profile 'work'
    let out = bin_with_home(home)
        .args(["--workspace", ws.to_str().unwrap(), "profiles", "work"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Install Claude tracking hooks for 'work'
    let out = bin_with_home(home)
        .args(["hooks", "install", "--profile", "work"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let status_out = bin_with_home(home)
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
    let sess_out = bin_with_home(home)
        .args(["sessions", "--profile", "work", "--json"])
        .output()
        .unwrap();
    assert!(
        sess_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&sess_out.stderr)
    );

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
    let table_out = bin_with_home(home)
        .args(["sessions", "--profile", "work"])
        .output()
        .unwrap();
    assert!(table_out.status.success());
    let table_text = String::from_utf8_lossy(&table_out.stdout);
    assert!(table_text.contains("~/IdeaProjects/sample-repo"));
    assert!(table_text.contains("Rust Tracker Migration"));
    assert!(table_text.contains("Add Rust session tracking"));

    // 4. Seed a legacy claude.json and verify `ai-docker launch claude-auto --resume sess-42 --ssh --dry-run`
    // migrates it to .claude.json and passes CLAUDE_CONFIG_DIR=/root/.claude without symlinking.
    let claude_cfg_dir = home
        .join(".ai-docker-profiles")
        .join("work")
        .join("claude-docker-config");
    fs::write(
        claude_cfg_dir.join("claude.json"),
        r#"{"mcpServers":{"jira":{"command":"uvx"}}}"#,
    )
    .unwrap();
    let launch_out = bin_with_home(home)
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
    assert!(
        launch_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&launch_out.stderr)
    );
    let cmd_str = String::from_utf8_lossy(&launch_out.stdout);
    assert!(cmd_str.contains("ai-docker.managed=true"));
    assert!(cmd_str.contains("ai-docker.profile=work"));
    assert!(cmd_str.contains("ai-docker.session-id=sess-42"));
    assert!(cmd_str.contains("CLAUDE_CONFIG_DIR=/root/.claude"));
    assert!(!cmd_str.contains("/root/.claude.json"));
    assert!(cmd_str.contains("claude --permission-mode auto --resume 'sess-42'"));
    assert!(cmd_str.contains("SSH_AUTH_SOCK="));
    assert!(!claude_cfg_dir.join("claude.json").exists());
    assert_eq!(
        fs::read_to_string(claude_cfg_dir.join(".claude.json")).unwrap(),
        r#"{"mcpServers":{"jira":{"command":"uvx"}}}"#
    );

    // 5. Uninstall hooks cleanly
    let uninstall_out = bin_with_home(home)
        .args(["hooks", "uninstall", "--profile", "work"])
        .output()
        .unwrap();
    assert!(uninstall_out.status.success());

    // 6. Seed Codex, OpenCode (SQLite), and Antigravity sessions under 'work' and verify unified listing + --tool filter
    let codex_dir = home
        .join(".ai-docker-profiles")
        .join("work")
        .join("codex-docker-config")
        .join("sessions")
        .join("2026")
        .join("12")
        .join("12");
    fs::create_dir_all(&codex_dir).unwrap();
    let codex_rollout = [
        json!({
            "timestamp": "2026-12-12T08:00:00Z",
            "type": "session_meta",
            "payload": { "id": "codex-77", "cwd": "/workspace/IdeaProjects-sample-repo" }
        })
        .to_string(),
        json!({
            "timestamp": "2026-12-12T08:00:05Z",
            "type": "event_msg",
            "payload": { "type": "user_message", "message": "Optimize query plan" }
        })
        .to_string(),
    ]
    .join("\n");
    fs::write(
        codex_dir.join("rollout-2026-12-12T08-00-00-codex-77.jsonl"),
        format!("{codex_rollout}\n"),
    )
    .unwrap();

    let oc_share = home
        .join(".ai-docker-profiles")
        .join("work")
        .join("opencode-docker")
        .join("local")
        .join("share")
        .join("opencode");
    fs::create_dir_all(&oc_share).unwrap();
    let conn = Connection::open(oc_share.join("opencode.db")).unwrap();
    conn.execute_batch(
        "CREATE TABLE session (
            id TEXT PRIMARY KEY,
            title TEXT,
            slug TEXT,
            directory TEXT,
            time_created INTEGER,
            time_updated INTEGER
        );",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO session VALUES ('ses_oc1', 'OpenCode API Audit', 'mint-fox', '/workspace/IdeaProjects-sample-repo', 1765500000000, 1765500100000)",
        [],
    )
    .unwrap();
    drop(conn);

    let agy_base = home
        .join(".ai-docker-profiles")
        .join("work")
        .join("antigravity-cli-docker-config")
        .join("antigravity-cli");
    let agy_logs = agy_base
        .join("brain")
        .join("agy-conv-1")
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(agy_base.join("cache")).unwrap();
    fs::create_dir_all(&agy_logs).unwrap();
    fs::write(
        agy_base.join("cache").join("last_conversations.json"),
        json!({ "/workspace/IdeaProjects-sample-repo": "agy-conv-1" }).to_string(),
    )
    .unwrap();
    fs::write(
        agy_logs.join("transcript.jsonl"),
        format!(
            "{}\n",
            json!({
                "type": "USER_INPUT",
                "created_at": "2026-12-12T08:15:00Z",
                "content": "Review architecture docs"
            })
        ),
    )
    .unwrap();

    // All 4 tools appear together in unified `ai-docker sessions --json`
    let all_out = bin_with_home(home)
        .args(["sessions", "--profile", "work", "--json"])
        .output()
        .unwrap();
    assert!(all_out.status.success());
    let all_parsed: Vec<Value> = serde_json::from_slice(&all_out.stdout).unwrap();
    assert_eq!(all_parsed.len(), 4);

    // Filter to Codex only
    let codex_only = bin_with_home(home)
        .args(["sessions", "--profile", "work", "--tool", "codex"])
        .output()
        .unwrap();
    assert!(codex_only.status.success());
    let codex_txt = String::from_utf8_lossy(&codex_only.stdout);
    assert!(codex_txt.contains("[CODEX]"));
    assert!(codex_txt.contains("Optimize query plan"));
    assert!(!codex_txt.contains("[CLAUDE]"));
    assert!(!codex_txt.contains("(missing host dir)"));

    // Seed a legacy pre-7b99b7b basename Codex rollout AND an unknown-dir Codex rollout
    fs::write(
        codex_dir.join("rollout-2026-05-20T08-00-00-codex-legacy.jsonl"),
        format!(
            "{}\n{}\n",
            json!({
                "timestamp": "2026-05-20T08:00:00Z",
                "type": "session_meta",
                "payload": { "id": "codex-legacy", "cwd": "/workspace/sample-repo" }
            }),
            json!({
                "timestamp": "2026-05-20T08:00:05Z",
                "type": "event_msg",
                "payload": { "type": "user_message", "message": "Legacy mount prompt" }
            })
        ),
    )
    .unwrap();
    fs::write(
        codex_dir.join("rollout-2026-05-20T09-00-00-codex-gone.jsonl"),
        format!(
            "{}\n{}\n",
            json!({
                "timestamp": "2026-05-20T09:00:00Z",
                "type": "session_meta",
                "payload": { "id": "codex-gone", "cwd": "/workspace/deleted-temp-dir" }
            }),
            json!({
                "timestamp": "2026-05-20T09:00:05Z",
                "type": "event_msg",
                "payload": { "type": "user_message", "message": "Gone dir prompt" }
            })
        ),
    )
    .unwrap();

    let legacy_check = bin_with_home(home)
        .args(["sessions", "--profile", "work", "--tool", "codex"])
        .output()
        .unwrap();
    assert!(legacy_check.status.success());
    let legacy_txt = String::from_utf8_lossy(&legacy_check.stdout);
    assert!(legacy_txt.contains("Legacy mount prompt"));
    assert!(legacy_txt.contains("/workspace/deleted-temp-dir (missing host dir)"));

    // Verify dry-run resume for Codex, OpenCode, and Antigravity
    let codex_resume = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "launch",
            "codex",
            "--resume",
            "codex-77",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&codex_resume.stdout)
        .contains("codex resume -s danger-full-access 'codex-77'"));
}

#[test]
fn end_to_end_cli_mounts_persistence_launch_flags_and_primary_lock() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let ws = home.join("IdeaProjects").join("main-app");
    let shared = home.join("IdeaProjects").join("shared-lib");
    let docs = home.join("docs");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&shared).unwrap();
    fs::create_dir_all(&docs).unwrap();

    // 1. Add persisted extra mounts (one rw, one ro)
    let add_rw = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "mounts",
            "add",
            shared.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        add_rw.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add_rw.stderr)
    );
    assert!(String::from_utf8_lossy(&add_rw.stdout).contains("/workspace/shared-lib"));

    let add_ro = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "mounts",
            "add",
            docs.to_str().unwrap(),
            "--ro",
        ])
        .output()
        .unwrap();
    assert!(
        add_ro.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add_ro.stderr)
    );
    assert!(String::from_utf8_lossy(&add_ro.stdout).contains("[ro]"));

    // 2. Primary workspace cannot be added as extra mount or removed
    let add_primary = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "mounts",
            "add",
            ws.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!add_primary.status.success());

    let rm_primary = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "mounts",
            "remove",
            ws.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!rm_primary.status.success());
    assert!(String::from_utf8_lossy(&rm_primary.stderr)
        .contains("Primary workspace cannot be unmounted"));

    // 3. List shows locked primary + persisted extra mounts
    let list_out = bin_with_home(home)
        .args(["--workspace", ws.to_str().unwrap(), "mounts", "list"])
        .output()
        .unwrap();
    assert!(list_out.status.success());
    let list_txt = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_txt.contains("[PRIMARY · locked]"));
    assert!(list_txt.contains("/workspace/shared-lib  [rw]"));
    assert!(list_txt.contains("/workspace/docs  [ro]"));

    // 4. `launch claude --dry-run` inherits persisted mounts, AI_DOCKER_EXTRA_MOUNTS, and Claude --add-dir
    let launch_out = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "launch",
            "claude",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(
        launch_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&launch_out.stderr)
    );
    let cmd_str = String::from_utf8_lossy(&launch_out.stdout);
    assert!(cmd_str.contains(":/workspace/shared-lib"));
    assert!(cmd_str.contains(":/workspace/docs:ro"));
    assert!(cmd_str.contains("AI_DOCKER_EXTRA_MOUNTS=/workspace/shared-lib:/workspace/docs"));
    assert!(cmd_str.contains("ai-docker.extra-mounts="));
    assert!(cmd_str.contains("--add-dir '/workspace/shared-lib' --add-dir '/workspace/docs'"));

    // 5. `--no-extra-mounts` ignores persisted mounts while still honoring explicit `-m`
    let override_out = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "launch",
            "codex",
            "--no-extra-mounts",
            "-m",
            &format!("{}:ro", shared.display()),
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(
        override_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&override_out.stderr)
    );
    let override_str = String::from_utf8_lossy(&override_out.stdout);
    assert!(override_str.contains(":/workspace/shared-lib:ro"));
    assert!(!override_str.contains("/workspace/docs"));
    assert!(override_str.contains("AI_DOCKER_EXTRA_MOUNTS=/workspace/shared-lib"));
    assert!(override_str.contains(
        "codex -s danger-full-access -c 'sandbox_workspace_write.writable_roots=[\"/workspace/shared-lib\"]'"
    ));

    // Antigravity and OpenCode also receive 4-tool extra-directory parity
    let agy_out = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "launch",
            "antigravity",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(agy_out.status.success());
    let agy_str = String::from_utf8_lossy(&agy_out.stdout);
    assert!(agy_str.contains("agy --add-dir '/workspace/shared-lib' --add-dir '/workspace/docs'"));

    let oc_out = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "launch",
            "opencode",
            "--dry-run",
        ])
        .output()
        .unwrap();
    assert!(oc_out.status.success());
    let oc_str = String::from_utf8_lossy(&oc_out.stdout);
    assert!(oc_str.contains("OPENCODE_CONFIG_CONTENT="));
    assert!(oc_str.contains("/workspace/shared-lib/**"));
    assert!(oc_str.contains("/workspace/docs/**"));

    // 6. Remove and clear work cleanly
    let rm_docs = bin_with_home(home)
        .args([
            "--workspace",
            ws.to_str().unwrap(),
            "mounts",
            "remove",
            "docs",
        ])
        .output()
        .unwrap();
    assert!(rm_docs.status.success());

    let clear_out = bin_with_home(home)
        .args(["--workspace", ws.to_str().unwrap(), "mounts", "clear"])
        .output()
        .unwrap();
    assert!(clear_out.status.success());

    let list_after = bin_with_home(home)
        .args(["--workspace", ws.to_str().unwrap(), "mounts"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&list_after.stdout).contains("Extra mounts: (none)"));
}
