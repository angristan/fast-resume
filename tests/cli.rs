use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::TempDir;

fn run_fr(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fr"))
        .args(args)
        .env_clear()
        .env("HOME", home)
        .output()
        .unwrap()
}

fn assert_success(output: Output) -> (String, String) {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        output.status.success(),
        "fr failed with {:?}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        stdout,
        stderr
    );
    (stdout, stderr)
}

fn assert_failure(output: Output) -> (String, String) {
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        !output.status.success(),
        "fr unexpectedly succeeded\nstdout:\n{}\nstderr:\n{}",
        stdout,
        stderr
    );
    (stdout, stderr)
}

fn write_codex_session(home: &Path, id: &str, directory: &str, prompt: &str) -> PathBuf {
    let session_dir = home.join(".codex/sessions/2026/06/28");
    fs::create_dir_all(&session_dir).unwrap();
    let session_file = session_dir.join(format!("rollout-2026-06-28T12-00-00-{id}.jsonl"));
    let rows = [
        json!({"type": "session_meta", "payload": {"id": id, "cwd": directory}}),
        json!({"type": "event_msg", "payload": {"type": "user_message", "message": prompt}}),
        json!({"type": "response_item", "payload": {"role": "assistant", "content": [{"text": "Done"}]}}),
    ];
    write_jsonl(&session_file, &rows);
    session_file
}

fn write_claude_session(home: &Path, id: &str, directory: &str, prompt: &str) -> PathBuf {
    let session_dir = home.join(".claude/projects/project");
    fs::create_dir_all(&session_dir).unwrap();
    let session_file = session_dir.join(format!("{id}.jsonl"));
    let rows = [
        json!({"type": "user", "cwd": directory, "message": {"content": prompt}}),
        json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done"}]}}),
    ];
    write_jsonl(&session_file, &rows);
    session_file
}

fn write_pi_session(home: &Path, id: &str, directory: &str, prompt: &str) -> PathBuf {
    let session_dir = home.join(".pi/agent/sessions/--repo-pi--");
    fs::create_dir_all(&session_dir).unwrap();
    let session_file = session_dir.join(format!("2026-07-15T10-00-00-000Z_{id}.jsonl"));
    let rows = [
        json!({"type": "session", "version": 3, "id": id, "timestamp": "2026-07-15T10:00:00.000Z", "cwd": directory}),
        json!({"type": "message", "id": "a1", "parentId": null, "timestamp": "2026-07-15T10:00:01.000Z", "message": {"role": "user", "content": prompt}}),
        json!({"type": "message", "id": "a2", "parentId": "a1", "timestamp": "2026-07-15T10:00:02.000Z", "message": {"role": "assistant", "content": [{"type": "text", "text": "Done"}]}}),
    ];
    write_jsonl(&session_file, &rows);
    session_file
}

fn write_new_agent_sessions(home: &Path) {
    let antigravity_id = "52d82992-7695-4d38-8d02-9747eecba839";
    let antigravity = home
        .join(".gemini/antigravity-cli/brain")
        .join(antigravity_id)
        .join(".system_generated/logs");
    fs::create_dir_all(&antigravity).unwrap();
    write_jsonl(
        &antigravity.join("transcript.jsonl"),
        &[
            json!({"source":"USER_EXPLICIT","type":"USER_INPUT","content":"<USER_REQUEST>Antigravity binary coverage</USER_REQUEST>"}),
        ],
    );

    let grok_id = "019edf9c-0000-7000-8000-000000000001";
    let grok = home.join(".grok/sessions/%2Frepo%2Fgrok").join(grok_id);
    fs::create_dir_all(&grok).unwrap();
    fs::write(
        grok.join("summary.json"),
        json!({"info":{"id":grok_id,"cwd":"/repo/grok"},"created_at":"2026-07-17T10:00:00Z"})
            .to_string(),
    )
    .unwrap();
    write_jsonl(
        &grok.join("updates.jsonl"),
        &[
            json!({"params":{"update":{"sessionUpdate":"user_message_chunk","content":{"text":"Grok binary coverage"}}}}),
        ],
    );

    let cursor = home.join(".cursor/chats/%2Frepo%2Fcursor/cursor123");
    fs::create_dir_all(&cursor).unwrap();
    let connection = rusqlite::Connection::open(cursor.join("store.db")).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE meta (key TEXT, value BLOB); CREATE TABLE blobs (key TEXT, value BLOB);",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO blobs (key, value) VALUES (?1, ?2)",
            (
                "u1",
                json!({"role":"user","content":"Cursor binary coverage"}).to_string(),
            ),
        )
        .unwrap();
}

fn write_kimi_session(home: &Path, id: &str, directory: &str, prompt: &str) -> PathBuf {
    let session_dir = home.join(".kimi-code/sessions/--repo-kimi--").join(id);
    let wire_dir = session_dir.join("agents/main");
    fs::create_dir_all(&wire_dir).unwrap();
    fs::write(
        session_dir.join("state.json"),
        json!({
            "id": id,
            "title": prompt,
            "createdAt": 1784110800000i64,
            "updatedAt": 1784110801000i64
        })
        .to_string(),
    )
    .unwrap();
    let wire_file = wire_dir.join("wire.jsonl");
    write_jsonl(
        &wire_file,
        &[
            json!({"type": "metadata", "protocol_version": "1.4", "created_at": 1784110800000i64}),
            json!({"type": "context.append_message", "time": 1784110801000i64, "message": {"role": "user", "content": prompt, "origin": {"kind": "user"}}}),
        ],
    );
    write_jsonl(
        &home.join(".kimi-code/session_index.jsonl"),
        &[json!({
            "sessionId": id,
            "sessionDir": session_dir.to_string_lossy(),
            "workDir": directory
        })],
    );
    wire_file
}

fn write_opencode_v2_session(home: &Path, id: &str, directory: &str, prompt: &str) {
    let data_dir = home.join(".local/share/opencode");
    fs::create_dir_all(&data_dir).unwrap();
    let connection = rusqlite::Connection::open(data_dir.join("opencode.db")).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL, title TEXT, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, type TEXT NOT NULL, seq INTEGER NOT NULL, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL, data TEXT NOT NULL);",
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO session_v2 (id, directory, title, time_created, time_updated) VALUES (?1, ?2, 'OpenCode 2 thread', 1784110800000, 1784110801000)",
            (id, directory),
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO session_message VALUES ('msg-1', ?1, 'user', 0, 1784110800500, 1784110800500, ?2)",
            (id, json!({"text": prompt}).to_string()),
        )
        .unwrap();
}

/// Minimal Vibe Unified Harness store: a published generation with an inline
/// history and a journal segment that appends the assistant reply.
fn write_vibe_unified_session(home: &Path, id: &str, directory: &str, prompt: &str) {
    let session_dir = home.join(".vibe/logs/session/unified").join(id);
    let generation_dir = session_dir.join("generations/0000000000000001");
    fs::create_dir_all(&generation_dir).unwrap();
    fs::create_dir_all(session_dir.join("journal")).unwrap();
    let message = |entry_id: &str, role: &str, text: &str| json!({"type": "message", "id": entry_id, "role": role, "content": [{"type": "text", "text": text}]});
    fs::write(
        generation_dir.join("runtime-state.json"),
        json!({
            "session_id": id,
            "storage_lifetime": "persistent",
            "session_metadata": {"cwd": directory, "agent_name": "auto-approve"},
            "identity": {"kind": "root", "session_id": id},
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        generation_dir.join("projection-state.json"),
        json!({"snapshot": {
            "session": {"id": id, "title": null, "createdAt": 1_784_110_800_000_i64},
            "history": {"entries": [message("u1", "user", prompt)]},
        }})
        .to_string(),
    )
    .unwrap();
    fs::write(
        generation_dir.join("manifest.json"),
        json!({
            "session_id": id,
            "runtime_state": {"path": "runtime-state.json"},
            "projection_state": {"path": "projection-state.json"},
            "recovery_journal_segment": {"path": "journal/0000000000000002.jsonl"},
        })
        .to_string(),
    )
    .unwrap();
    let reply = json!({
        "type": "projection_delta",
        "payload": {"delta": [{"op": "append_entry", "entry": message("a1", "assistant", "Journal reply")}]},
    });
    fs::write(
        session_dir.join("journal/0000000000000002.jsonl"),
        format!("{reply}\n"),
    )
    .unwrap();
    fs::write(
        session_dir.join("CURRENT"),
        json!({"session_id": id, "generation": "0000000000000001"}).to_string(),
    )
    .unwrap();
}

/// Minimal Vibe target-runtime (`session_api`) store under `unified/<id>/target/`.
fn write_vibe_target_session(home: &Path, id: &str, directory: &str, prompt: &str) {
    let session_dir = home.join(".vibe/logs/session/unified").join(id);
    let target_dir = session_dir.join("target");
    fs::create_dir_all(&target_dir).unwrap();
    fs::write(target_dir.join("session.json"), "{}").unwrap();
    let session_obj = json!({
        "id": id,
        "rootSessionId": id,
        "parentSessionId": null,
        "title": null,
        "status": "waiting",
        "createdAt": 1_798_620_000_000_i64,
        "updatedAt": 1_798_621_000_000_i64,
        "archivedAt": null,
    });
    fs::write(
        target_dir.join("session.summary.json"),
        json!({
            "sessionId": id,
            "session": session_obj,
            "hasChildren": false,
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        target_dir.join("session.record.json"),
        json!({
            "sessionId": id,
            "state": {
                "session": session_obj,
                "history": {
                    "items": [
                        {
                            "type": "message",
                            "role": "user",
                            "content": [{"type": "text", "text": prompt}],
                        },
                        {
                            "type": "message",
                            "role": "assistant",
                            "content": [{"type": "text", "text": "Target reply"}],
                        },
                    ]
                }
            },
            "agentConfig": {"workdir": directory},
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        target_dir.join("pins.json"),
        json!({"agent_name": "auto-approve"}).to_string(),
    )
    .unwrap();
}

fn write_jsonl(path: &Path, rows: &[Value]) {
    fs::write(
        path,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
}

#[test]
fn list_stats_and_rebuild_work_through_the_binary() {
    let temp = TempDir::new().unwrap();
    write_codex_session(
        temp.path(),
        "abc123",
        "/repo/backend",
        "Review binary CLI coverage",
    );

    let (list_stdout, list_stderr) = assert_success(run_fr(temp.path(), &["--list"]));
    assert!(list_stderr.is_empty());
    assert!(list_stdout.contains("Agent"));
    assert!(list_stdout.contains("Title"));
    assert!(list_stdout.contains("Directory"));
    assert!(list_stdout.contains("ID"));
    assert!(list_stdout.contains("codex"));
    assert!(list_stdout.contains("Review binary CLI coverage"));
    assert!(list_stdout.contains("/repo/backend"));
    assert!(list_stdout.contains("abc123"));
    assert!(list_stdout.contains("Showing 1 of 1 sessions"));

    let (stats_stdout, stats_stderr) = assert_success(run_fr(temp.path(), &["--stats"]));
    assert!(stats_stderr.is_empty());
    assert!(stats_stdout.contains("Index Statistics"));
    assert!(stats_stdout.contains("Total sessions          1"));
    assert!(stats_stdout.contains("Data by Agent"));
    assert!(stats_stdout.contains("codex"));

    let (rebuild_stdout, rebuild_stderr) =
        assert_success(run_fr(temp.path(), &["--rebuild", "--list"]));
    assert!(rebuild_stdout.contains("Review binary CLI coverage"));
    assert!(rebuild_stdout.contains("Showing 1 of 1 sessions"));
    assert!(rebuild_stderr.contains("Indexed 1 sessions"));
}

#[test]
fn json_uses_claude_custom_title() {
    let temp = TempDir::new().unwrap();
    let session_file = write_claude_session(
        temp.path(),
        "claude-renamed",
        "/repo/claude",
        "Original Claude prompt",
    );
    let mut transcript = fs::read_to_string(&session_file).unwrap();
    transcript.push('\n');
    transcript.push_str(
        &json!({
            "type": "custom-title",
            "customTitle": "Named Claude session",
            "sessionId": "claude-renamed"
        })
        .to_string(),
    );
    fs::write(session_file, transcript).unwrap();

    let (stdout, stderr) = assert_success(run_fr(
        temp.path(),
        &["--json", "--agent", "claude", "--all"],
    ));
    assert!(stderr.is_empty());
    let output: Value = serde_json::from_str(&stdout).unwrap();
    let sessions = output["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], "claude-renamed");
    assert_eq!(sessions[0]["title"], "Named Claude session");
}

#[test]
fn json_uses_claude_sidecar_custom_title() {
    let temp = TempDir::new().unwrap();
    write_claude_session(
        temp.path(),
        "claude-sidecar",
        "/repo/claude",
        "Original Claude prompt",
    );
    let sidecar_dir = temp.path().join(".claude/projects/project/claude-sidecar");
    fs::create_dir_all(&sidecar_dir).unwrap();
    fs::write(
        sidecar_dir.join("custom-title.json"),
        json!({"customTitle": "Sidecar Claude session"}).to_string(),
    )
    .unwrap();

    let (stdout, stderr) = assert_success(run_fr(
        temp.path(),
        &["--json", "--agent", "claude", "--all"],
    ));
    assert!(stderr.is_empty());
    let output: Value = serde_json::from_str(&stdout).unwrap();
    let sessions = output["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["id"], "claude-sidecar");
    assert_eq!(sessions[0]["title"], "Sidecar Claude session");
}

#[test]
fn list_removes_stale_sessions_on_incremental_refresh() {
    let temp = TempDir::new().unwrap();
    let session_file = write_codex_session(
        temp.path(),
        "gone123",
        "/repo/backend",
        "Delete stale indexed session",
    );

    let (first_stdout, _) = assert_success(run_fr(temp.path(), &["--list"]));
    assert!(first_stdout.contains("gone123"));

    fs::remove_file(session_file).unwrap();

    let (second_stdout, second_stderr) = assert_success(run_fr(temp.path(), &["--list"]));
    assert!(second_stderr.is_empty());
    assert!(second_stdout.contains("No sessions found."));
    assert!(!second_stdout.contains("gone123"));
}

#[test]
fn stats_reports_empty_index_friendly_message() {
    let temp = TempDir::new().unwrap();

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--stats"]));

    assert!(stderr.is_empty());
    assert!(stdout.contains("No sessions indexed."));
    assert!(!stdout.contains("Index Statistics"));
}

#[test]
fn list_footer_counts_filtered_matches() {
    let temp = TempDir::new().unwrap();
    write_codex_session(
        temp.path(),
        "backend123",
        "/repo/backend",
        "Needle backend investigation",
    );
    write_codex_session(
        temp.path(),
        "frontend123",
        "/repo/frontend",
        "Frontend polish session",
    );
    write_claude_session(
        temp.path(),
        "claude123",
        "/repo/backend",
        "Claude backend architecture review",
    );
    write_pi_session(
        temp.path(),
        "pi123",
        "/repo/pi",
        "Pi adapter integration coverage",
    );
    write_kimi_session(
        temp.path(),
        "kimi123",
        "/repo/kimi",
        "Kimi adapter integration coverage",
    );

    let (query_stdout, _) = assert_success(run_fr(temp.path(), &["--list", "Needle"]));
    assert!(query_stdout.contains("backend123"));
    assert!(!query_stdout.contains("frontend123"));
    assert!(!query_stdout.contains("claude123"));
    assert!(!query_stdout.contains("pi123"));
    assert!(!query_stdout.contains("kimi123"));
    assert!(query_stdout.contains("Showing 1 of 1 sessions"));

    let (directory_stdout, _) = assert_success(run_fr(temp.path(), &["--list", "-d", "backend"]));
    assert!(directory_stdout.contains("backend123"));
    assert!(directory_stdout.contains("claude123"));
    assert!(!directory_stdout.contains("frontend123"));
    assert!(!directory_stdout.contains("pi123"));
    assert!(!directory_stdout.contains("kimi123"));
    assert!(directory_stdout.contains("Showing 2 of 2 sessions"));

    let (agent_stdout, _) = assert_success(run_fr(temp.path(), &["--list", "-a", "claude"]));
    assert!(agent_stdout.contains("claude123"));
    assert!(!agent_stdout.contains("backend123"));
    assert!(!agent_stdout.contains("frontend123"));
    assert!(!agent_stdout.contains("pi123"));
    assert!(!agent_stdout.contains("kimi123"));
    assert!(agent_stdout.contains("Showing 1 of 1 sessions"));

    let (pi_stdout, _) = assert_success(run_fr(temp.path(), &["--list", "agent:pi"]));
    assert!(pi_stdout.contains("pi123"));
    assert!(pi_stdout.contains("Pi adapter integration coverage"));
    assert!(!pi_stdout.contains("backend123"));
    assert!(!pi_stdout.contains("kimi123"));
    assert!(pi_stdout.contains("Showing 1 of 1 sessions"));

    let (kimi_stdout, _) = assert_success(run_fr(temp.path(), &["--list", "agent:kimi"]));
    assert!(kimi_stdout.contains("kimi123"));
    assert!(kimi_stdout.contains("Kimi adapter integration coverage"));
    assert!(!kimi_stdout.contains("pi123"));
    assert!(kimi_stdout.contains("Showing 1 of 1 sessions"));
}

#[test]
fn lists_antigravity_cursor_and_grok_sessions() {
    let temp = TempDir::new().unwrap();
    write_new_agent_sessions(temp.path());

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--list"]));

    assert!(stderr.is_empty());
    for expected in [
        "antigravity",
        "Antigravity binary coverage",
        "cursor",
        "Cursor binary coverage",
        "grok",
        "Grok binary coverage",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected} in:\n{stdout}"
        );
    }
    assert!(stdout.contains("Showing 3 of 3 sessions"));
}

fn write_fx_session(home: &Path, id: &str, directory: &str, prompt: &str) -> PathBuf {
    let session_dir = home.join(".fx/sessions").join(id);
    fs::create_dir_all(&session_dir).unwrap();
    fs::write(
        session_dir.join("session.json"),
        json!({
            "schema_version": 4,
            "id": id,
            "workspace_root": directory,
            "origin_workspace_root": directory,
            "created_at_ms": 1792043605269i64,
            "updated_at_ms": 1792043664676i64,
            "title": prompt,
            "subagent_child": false
        })
        .to_string(),
    )
    .unwrap();
    let events = session_dir.join("events.jsonl");
    write_jsonl(
        &events,
        &[
            json!({"schema_version": 3, "seq": 1, "timestamp_ms": 1792043664676i64, "event": {"user": {"text": prompt, "images": [], "work_id": null}}}),
            json!({"schema_version": 3, "seq": 2, "timestamp_ms": 1792043664676i64, "event": {"assistant": {"text": "fx event log reply", "standalone_response": false}}}),
        ],
    );
    events
}

#[test]
fn lists_and_filters_fx_sessions() {
    let temp = TempDir::new().unwrap();
    write_fx_session(
        temp.path(),
        "-H_3CwaOxcI3",
        "/repo/fx",
        "fx binary coverage",
    );
    write_pi_session(temp.path(), "pi123", "/repo/pi", "Pi neighbour session");

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--list", "agent:fx"]));
    assert!(stderr.is_empty());
    assert!(stdout.contains("fx binary coverage"));
    assert!(!stdout.contains("Pi neighbour session"));
    assert!(stdout.contains("Showing 1 of 1 sessions"));

    let (stdout, _) = assert_success(run_fr(temp.path(), &["--json", "event log reply"]));
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    let sessions = payload["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["agent"], "fx");
    assert_eq!(sessions[0]["id"], "-H_3CwaOxcI3");
    assert_eq!(sessions[0]["directory"], "/repo/fx");
    assert_eq!(
        sessions[0]["resume_command"],
        json!(["fx", "resume", "--id", "-H_3CwaOxcI3"])
    );
}

fn write_hermes_session(home: &Path, id: &str, directory: &str, title: &str, prompt: &str) {
    let hermes_dir = home.join(".hermes");
    fs::create_dir_all(&hermes_dir).unwrap();
    let conn = rusqlite::Connection::open(hermes_dir.join("state.db")).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS sessions (
            id TEXT PRIMARY KEY,
            source TEXT NOT NULL,
            model_config TEXT,
            started_at REAL NOT NULL,
            last_activity_at REAL,
            title TEXT,
            cwd TEXT,
            hidden INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            session_id TEXT NOT NULL,
            role TEXT NOT NULL,
            content TEXT,
            timestamp REAL NOT NULL,
            active INTEGER NOT NULL DEFAULT 1,
            compacted INTEGER NOT NULL DEFAULT 0,
            display_kind TEXT,
            _compressed_summary INTEGER NOT NULL DEFAULT 0
        );
        "#,
    )
    .unwrap();
    conn.execute(
        "INSERT INTO sessions (id, source, started_at, last_activity_at, title, cwd)
         VALUES (?1, 'local', 1784110800.0, 1784110860.0, ?2, ?3)",
        rusqlite::params![id, title, directory],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages (session_id, role, content, timestamp)
         VALUES (?1, 'user', ?2, 1784110801.0)",
        rusqlite::params![id, prompt],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages (session_id, role, content, timestamp)
         VALUES (?1, 'assistant', 'Hermes SQLite reply', 1784110805.0)",
        rusqlite::params![id],
    )
    .unwrap();
}

#[test]
fn lists_and_filters_hermes_sessions() {
    let temp = TempDir::new().unwrap();
    write_hermes_session(
        temp.path(),
        "20260715_120000_abc123",
        "/repo/hermes",
        "Hermes binary coverage",
        "Check Hermes indexing",
    );
    write_pi_session(temp.path(), "pi123", "/repo/pi", "Pi neighbour session");

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--list", "agent:hermes"]));
    assert!(stderr.is_empty());
    assert!(stdout.contains("Hermes binary coverage"));
    assert!(!stdout.contains("Pi neighbour session"));
    assert!(stdout.contains("Showing 1 of 1 sessions"));

    let (stdout, _) = assert_success(run_fr(temp.path(), &["--json", "Hermes SQLite reply"]));
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    let sessions = payload["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["agent"], "hermes");
    assert_eq!(sessions[0]["id"], "20260715_120000_abc123");
    assert_eq!(sessions[0]["directory"], "/repo/hermes");
    assert_eq!(
        sessions[0]["resume_command"],
        json!(["hermes", "--resume", "20260715_120000_abc123"])
    );

    let (yolo_stdout, _) =
        assert_success(run_fr(temp.path(), &["--json", "--yolo", "agent:hermes"]));
    let yolo_payload: Value = serde_json::from_str(&yolo_stdout).unwrap();
    assert_eq!(
        yolo_payload["sessions"][0]["resume_command"],
        json!(["hermes", "--yolo", "--resume", "20260715_120000_abc123"])
    );

    let custom_home = TempDir::new().unwrap();
    let custom_hermes_root = custom_home.path().join("custom-hermes");
    write_hermes_session(
        custom_home.path(),
        "hermes-env",
        "/repo/hermes-env",
        "Custom HERMES_HOME session",
        "Custom profile prompt",
    );
    fs::rename(custom_home.path().join(".hermes"), &custom_hermes_root).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fr"))
        .args(["--json", "agent:hermes"])
        .env_clear()
        .env("HOME", custom_home.path())
        .env("HERMES_HOME", &custom_hermes_root)
        .output()
        .unwrap();
    let (env_stdout, env_stderr) = assert_success(output);
    assert!(env_stderr.is_empty());
    let env_payload: Value = serde_json::from_str(&env_stdout).unwrap();
    let env_sessions = env_payload["sessions"].as_array().unwrap();
    assert_eq!(env_sessions.len(), 1);
    assert_eq!(env_sessions[0]["id"], "hermes-env");
}

#[test]
fn lists_vibe_unified_sessions() {
    let temp = TempDir::new().unwrap();
    write_vibe_unified_session(
        temp.path(),
        "78d0ee76-eab3-2b24-2ce9-bcea786ae55b",
        "/repo/vibe",
        "Vibe unified binary coverage",
    );

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--json", "journal reply"]));

    assert!(stderr.is_empty());
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    let sessions = payload["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["agent"], "vibe");
    assert_eq!(sessions[0]["title"], "Vibe unified binary coverage");
    assert_eq!(sessions[0]["directory"], "/repo/vibe");
    assert_eq!(
        sessions[0]["resume_command"],
        json!([
            "vibe",
            "--agent",
            "auto-approve",
            "--resume",
            "78d0ee76-eab3-2b24-2ce9-bcea786ae55b"
        ])
    );
}

#[test]
fn lists_vibe_target_sessions() {
    let temp = TempDir::new().unwrap();
    write_vibe_target_session(
        temp.path(),
        "034935bd-fb00-f551-9513-3d70314ddb06",
        "/repo/vibe-target",
        "Vibe target binary coverage",
    );

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--json", "target reply"]));

    assert!(stderr.is_empty());
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    let sessions = payload["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["agent"], "vibe");
    assert_eq!(sessions[0]["title"], "Vibe target binary coverage");
    assert_eq!(sessions[0]["directory"], "/repo/vibe-target");
    assert_eq!(
        sessions[0]["resume_command"],
        json!([
            "vibe",
            "--agent",
            "auto-approve",
            "--resume",
            "034935bd-fb00-f551-9513-3d70314ddb06"
        ])
    );
}

#[test]
fn lists_opencode_v2_sessions() {
    let temp = TempDir::new().unwrap();
    write_opencode_v2_session(
        temp.path(),
        "ses_v2",
        "/repo/opencode",
        "OpenCode 2 binary coverage",
    );

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--json", "binary coverage"]));

    assert!(stderr.is_empty());
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    let sessions = payload["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["agent"], "opencode");
    assert_eq!(sessions[0]["id"], "ses_v2");
    assert_eq!(sessions[0]["title"], "OpenCode 2 thread");
    assert_eq!(sessions[0]["directory"], "/repo/opencode");
    assert_eq!(
        sessions[0]["resume_command"],
        json!(["opencode", "/repo/opencode", "--session", "ses_v2"])
    );

    rusqlite::Connection::open(temp.path().join(".local/share/opencode/opencode.db"))
        .unwrap()
        .execute_batch(r#"
            CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER,
                type TEXT, time_created INTEGER, time_updated INTEGER, data TEXT);
            INSERT INTO session_message VALUES
                ('msg-2', 'ses_v2', 'assistant', 1, 1784110802000, 1784110802000, '{"content":[]}');
            INSERT INTO session_part VALUES
                ('msg-2', 'ses_v2', 0, 'text', 1784110803000, 1784110803000, '{"type":"text","text":"quasar"}');
        "#)
        .unwrap();
    let (stdout, _) = assert_success(run_fr(temp.path(), &["--json", "quasar"]));
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(payload["sessions"][0]["id"], "ses_v2");
}

#[test]
fn opencode_refresh_keeps_damaged_history_and_updates_healthy_sessions() {
    let temp = TempDir::new().unwrap();
    let home = temp.path();
    write_opencode_v2_session(home, "ses_bad", "/repo", "originalword");
    let search = |word: &str| {
        let (stdout, _) = assert_success(run_fr(home, &["--json", word]));
        let result: Value = serde_json::from_str(&stdout).unwrap();
        result["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|session| session["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(search("originalword"), ["ses_bad"]);
    let conn = rusqlite::Connection::open(home.join(".local/share/opencode/opencode.db")).unwrap();
    conn.execute_batch(r#"
        UPDATE session_message SET data = '{', time_updated = 1784110803000;
        INSERT INTO session_v2 VALUES ('ses_good', NULL, '/repo', 'Other', 1784110804000, 1784110804000);
        INSERT INTO session_message VALUES ('msg-2', 'ses_good', 'user', 0, 1784110804000, 1784110804000, '{"text":"healthyword"}');
    "#).unwrap();
    assert_eq!(search("healthyword"), ["ses_good"]);
    assert_eq!(search("originalword"), ["ses_bad"]);

    conn.execute(
        r#"UPDATE session_message SET data = '{"text":"repairedword"}' WHERE id = 'msg-1'"#,
        [],
    )
    .unwrap();
    assert_eq!(search("repairedword"), ["ses_bad"]);
    assert!(search("originalword").is_empty());
}

#[test]
fn lists_copilot_vscode_session_logs() {
    let temp = TempDir::new().unwrap();
    let storage_dir = if cfg!(target_os = "macos") {
        "Library/Application Support/Code"
    } else {
        ".config/Code"
    };
    let workspace_dir = temp
        .path()
        .join(storage_dir)
        .join("User/workspaceStorage/ws1");
    fs::create_dir_all(workspace_dir.join("chatSessions")).unwrap();
    fs::write(
        workspace_dir.join("workspace.json"),
        json!({"folder": "file:///repo/vscode"}).to_string(),
    )
    .unwrap();
    write_jsonl(
        &workspace_dir.join("chatSessions/vscode-log.jsonl"),
        &[
            json!({"kind": 0, "v": {"version": 3, "sessionId": "vscode-log", "requests": []}}),
            json!({"kind": 2, "k": ["requests"], "v": [{"message": {"text": "VS Code log binary coverage"}, "response": [{"value": "Done"}]}]}),
        ],
    );

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--json"]));

    assert!(stderr.is_empty());
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    let sessions = payload["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["agent"], "copilot-vscode");
    assert_eq!(sessions[0]["title"], "VS Code log binary coverage");
    assert_eq!(
        sessions[0]["resume_command"],
        json!(["code", "/repo/vscode"])
    );
}

#[test]
fn skips_subagent_sessions() {
    let temp = TempDir::new().unwrap();
    let main = write_codex_session(temp.path(), "codex-main", "/repo/codex", "Fix the bug");
    write_jsonl(
        &main.with_file_name("rollout-2026-06-28T12-00-00-codex-review.jsonl"),
        &[
            json!({"type": "session_meta", "payload": {"id": "codex-review", "source": {"subagent": "review"}}}),
            json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Review the fix"}}),
        ],
    );
    write_opencode_v2_session(temp.path(), "ses_main", "/repo/opencode", "Fix the bug");
    rusqlite::Connection::open(temp.path().join(".local/share/opencode/opencode.db"))
        .unwrap()
        .execute_batch(
            r#"INSERT INTO session_v2 (id, parent_id, directory, title, time_created, time_updated)
               VALUES ('ses_child', 'ses_main', '/repo/opencode', 'Explore', 1784110800000, 1784110801000);
               INSERT INTO session_message
               VALUES ('msg-2', 'ses_child', 'user', 0, 1784110800500, 1784110800500, '{"text":"Explore"}');"#,
        )
        .unwrap();
    let grok_workspace = temp.path().join(".grok/sessions/%2Frepo%2Fgrok");
    for (id, kind) in [("grok-main", "headless"), ("grok-child", "subagent")] {
        let session_dir = grok_workspace.join(id);
        fs::create_dir_all(&session_dir).unwrap();
        fs::write(
            session_dir.join("summary.json"),
            json!({"info": {"id": id, "cwd": "/repo/grok"}, "session_kind": kind}).to_string(),
        )
        .unwrap();
        write_jsonl(
            &session_dir.join("updates.jsonl"),
            &[
                json!({"params":{"update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"Prompt"}}}}),
            ],
        );
    }
    let copilot = temp.path().join(".copilot/session-state");
    for (id, detached) in [
        ("copilot-main", None),
        ("copilot-detached", Some("copilot-main")),
    ] {
        let session_dir = copilot.join(id);
        fs::create_dir_all(&session_dir).unwrap();
        let mut start = json!({"type": "session.start", "data": {"sessionId": id}});
        if let Some(parent) = detached {
            start["data"]["detachedFromSpawningParentSessionId"] = json!(parent);
        }
        write_jsonl(
            &session_dir.join("events.jsonl"),
            &[
                start,
                json!({"type": "user.message", "data": {"content": "Prompt"}}),
                json!({"type": "assistant.message", "data": {"content": "Done"}}),
            ],
        );
    }

    let (stdout, _) = assert_success(run_fr(temp.path(), &["--json"]));

    let payload: Value = serde_json::from_str(&stdout).unwrap();
    let mut ids: Vec<_> = payload["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|session| session["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["codex-main", "copilot-main", "grok-main", "ses_main"]);
}

#[test]
fn json_output_is_stable_and_paginated() {
    let temp = TempDir::new().unwrap();
    for (id, prompt) in [
        ("json-a", "JSON pagination alpha"),
        ("json-b", "JSON pagination beta"),
        ("json-c", "JSON pagination gamma"),
    ] {
        write_codex_session(temp.path(), id, "/repo/json", prompt);
        thread::sleep(Duration::from_millis(10));
    }

    let (first_stdout, first_stderr) = assert_success(run_fr(
        temp.path(),
        &["--json", "--limit", "2", "JSON pagination"],
    ));
    assert!(first_stderr.is_empty());
    let first: Value = serde_json::from_str(&first_stdout).unwrap();
    assert_eq!(first["schema_version"], 1);
    assert_eq!(first["meta"]["state"], "more");
    assert_eq!(first["meta"]["total"], 3);
    assert_eq!(first["meta"]["offset"], 0);
    assert_eq!(first["meta"]["limit"], 2);
    assert_eq!(first["meta"]["returned"], 2);
    assert_eq!(first["meta"]["next_offset"], 2);
    let first_sessions = first["sessions"].as_array().unwrap();
    assert_eq!(first_sessions.len(), 2);
    for session in first_sessions {
        assert_eq!(session["agent"], "codex");
        assert_eq!(session["directory"], "/repo/json");
        assert_eq!(session["message_count"], 1);
        assert!(session["timestamp"].as_str().is_some());
        assert_eq!(session["resume_command"][0], "codex");
        assert_eq!(session["resume_command"][1], "resume");
        assert!(session.get("content").is_none());
        assert!(session.get("mtime").is_none());
        assert!(session.get("yolo").is_none());
    }

    let (second_stdout, second_stderr) = assert_success(run_fr(
        temp.path(),
        &["--json", "--limit", "2", "--offset", "2", "JSON pagination"],
    ));
    assert!(second_stderr.is_empty());
    let second: Value = serde_json::from_str(&second_stdout).unwrap();
    assert_eq!(second["meta"]["state"], "complete");
    assert_eq!(second["meta"]["returned"], 1);
    assert!(second["meta"]["next_offset"].is_null());

    let mut ids: Vec<_> = first_sessions
        .iter()
        .chain(second["sessions"].as_array().unwrap())
        .map(|session| session["id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids, vec!["json-a", "json-b", "json-c"]);

    let (past_stdout, _) = assert_success(run_fr(
        temp.path(),
        &["--json", "--offset", "99", "JSON pagination"],
    ));
    let past: Value = serde_json::from_str(&past_stdout).unwrap();
    assert_eq!(past["meta"]["state"], "past_end");
    assert_eq!(past["meta"]["returned"], 0);

    let (all_stdout, _) = assert_success(run_fr(
        temp.path(),
        &["--json", "--all", "--offset", "1", "JSON pagination"],
    ));
    let all: Value = serde_json::from_str(&all_stdout).unwrap();
    assert_eq!(all["meta"]["state"], "complete");
    assert_eq!(all["meta"]["returned"], 2);
}

fn write_env_sessions(home: &Path) {
    write_codex_session(home, "env-codex", "/repo/codex", "Relocated history");
    write_jsonl(
        &home.join(".codex/session_index.jsonl"),
        &[
            json!({"id": "env-codex", "thread_name": "Custom Codex title", "updated_at": "2026-07-15T10:00:00Z"}),
        ],
    );
    write_claude_session(home, "env-claude", "/repo/claude", "Relocated history");
    write_fx_session(home, "env-fx", "/repo/fx", "Relocated history");
    write_vibe_unified_session(home, "env-vibe", "/repo/vibe", "Relocated history");
    write_opencode_v2_session(home, "env-opencode", "/repo/opencode", "Relocated history");
    let copilot = home.join(".copilot/session-state/env-copilot");
    fs::create_dir_all(&copilot).unwrap();
    write_jsonl(
        &copilot.join("events.jsonl"),
        &[
            json!({"type": "session.start", "data": {"sessionId": "env-copilot"}}),
            json!({"type": "user.message", "data": {"content": "Relocated history"}}),
        ],
    );
    let crush = home.join(".local/share/crush");
    fs::create_dir_all(&crush).unwrap();
    let data_dir = home.join("crush-project-data");
    fs::create_dir_all(&data_dir).unwrap();
    let db = rusqlite::Connection::open(data_dir.join("crush.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT, message_count INTEGER, updated_at INTEGER, created_at INTEGER);
         CREATE TABLE messages (session_id TEXT, role TEXT, parts TEXT, created_at INTEGER, updated_at INTEGER);
         INSERT INTO sessions VALUES ('env-crush', NULL, 'Relocated history', 1, 1784110800, 1784110800);",
    ).unwrap();
    db.execute(
        "INSERT INTO messages VALUES ('env-crush', 'user', ?1, 1784110800, 1784110800)",
        [json!([{"type": "text", "data": {"text": "Relocated history"}}]).to_string()],
    )
    .unwrap();
    fs::write(
        crush.join("projects.json"),
        json!({"projects": [{"path": "/repo/crush", "data_dir": data_dir}]}).to_string(),
    )
    .unwrap();
}

const AGENT_HOME_OVERRIDES: [(&str, &str); 6] = [
    ("CODEX_HOME", ".codex"),
    ("CLAUDE_CONFIG_DIR", ".claude"),
    ("FX_HOME", ".fx"),
    ("COPILOT_HOME", ".copilot"),
    ("VIBE_HOME", ".vibe"),
    ("XDG_DATA_HOME", ".local/share"),
];

fn assert_env_sessions(output: Output) {
    let (stdout, _) = assert_success(output);
    let payload: Value = serde_json::from_str(&stdout).unwrap();
    let sessions = payload["sessions"].as_array().unwrap();
    let mut ids: Vec<_> = sessions.iter().map(|s| s["id"].as_str().unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        [
            "env-claude",
            "env-codex",
            "env-copilot",
            "env-crush",
            "env-fx",
            "env-opencode",
            "env-vibe"
        ]
    );
    let codex = sessions.iter().find(|s| s["id"] == "env-codex").unwrap();
    assert_eq!(codex["title"], "Custom Codex title");
    assert_eq!(
        codex["resume_command"],
        json!(["codex", "resume", "env-codex"])
    );
}

#[test]
fn agent_home_overrides_discover_relocated_sessions_and_titles() {
    let home = TempDir::new().unwrap();
    let storage = TempDir::new().unwrap();
    write_env_sessions(storage.path());
    // A valid default store must not override the explicitly selected one.
    write_codex_session(
        home.path(),
        "default-decoy",
        "/repo/default",
        "Relocated history",
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_fr"));
    command
        .args(["--json", "Relocated history"])
        .env_clear()
        .env("HOME", home.path());
    for (name, suffix) in AGENT_HOME_OVERRIDES {
        command.env(name, storage.path().join(suffix));
    }
    assert_env_sessions(command.output().unwrap());
    // The same stores must remain searchable during incremental refresh.
    assert_env_sessions(command.output().unwrap());

    // Crush's own override takes precedence over XDG_DATA_HOME.
    let crush_override = storage.path().join("custom crush");
    fs::rename(storage.path().join(".local/share/crush"), &crush_override).unwrap();
    command.env("CRUSH_GLOBAL_DATA", crush_override);
    assert_env_sessions(command.output().unwrap());
}

#[test]
fn empty_agent_home_overrides_keep_default_stores() {
    let home = TempDir::new().unwrap();
    write_env_sessions(home.path());
    let mut command = Command::new(env!("CARGO_BIN_EXE_fr"));
    command
        .args(["--json", "Relocated history"])
        .env_clear()
        .env("HOME", home.path());
    assert_env_sessions(command.output().unwrap());
    for (name, _) in AGENT_HOME_OVERRIDES {
        command.env(name, "");
    }
    command.env("CRUSH_GLOBAL_DATA", "");
    assert_env_sessions(command.output().unwrap());
}

#[test]
fn relative_xdg_data_home_and_fx_home_keep_default_stores() {
    let home = TempDir::new().unwrap();
    write_env_sessions(home.path());
    assert_env_sessions(
        Command::new(env!("CARGO_BIN_EXE_fr"))
            .args(["--json", "Relocated history"])
            .env_clear()
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", "relative-data")
            .env("FX_HOME", "relative-fx")
            .output()
            .unwrap(),
    );
}

#[test]
fn xdg_cache_home_controls_index_location() {
    let temp = TempDir::new().unwrap();
    let xdg_cache_home = temp.path().join("custom-cache");
    write_codex_session(temp.path(), "xdg123", "/repo/backend", "XDG cache");

    let output = Command::new(env!("CARGO_BIN_EXE_fr"))
        .arg("--list")
        .env_clear()
        .env("HOME", temp.path())
        .env("XDG_CACHE_HOME", &xdg_cache_home)
        .output()
        .unwrap();
    assert_success(output);

    assert!(
        xdg_cache_home
            .join("fast-resume/tantivy_index/meta.json")
            .is_file()
    );
    assert!(!temp.path().join(".cache/fast-resume").exists());
}

#[test]
fn relative_xdg_cache_home_is_ignored() {
    let temp = TempDir::new().unwrap();
    write_codex_session(
        temp.path(),
        "xdg-relative",
        "/repo/backend",
        "Invalid XDG cache",
    );

    let output = Command::new(env!("CARGO_BIN_EXE_fr"))
        .arg("--list")
        .env_clear()
        .env("HOME", temp.path())
        .env("XDG_CACHE_HOME", "relative-cache")
        .output()
        .unwrap();
    assert_success(output);

    assert!(
        temp.path()
            .join(".cache/fast-resume/tantivy_index/meta.json")
            .is_file()
    );
}

#[test]
fn broken_index_fails_loudly_instead_of_reporting_zero_sessions() {
    let temp = TempDir::new().unwrap();
    write_codex_session(temp.path(), "broken123", "/repo/backend", "Broken index");
    assert_success(run_fr(temp.path(), &["--list"]));

    let meta = temp
        .path()
        .join(".cache/fast-resume/tantivy_index/meta.json");
    fs::write(meta, "not json").unwrap();

    let (stdout, stderr) = assert_failure(run_fr(temp.path(), &["--json"]));
    assert!(stdout.is_empty());
    assert!(!stderr.is_empty());
}

#[test]
fn flag_polish_covers_alias_conflicts_and_stats_filters() {
    let temp = TempDir::new().unwrap();
    write_codex_session(
        temp.path(),
        "codex123",
        "/repo/backend",
        "Codex stats session",
    );
    write_claude_session(
        temp.path(),
        "claude123",
        "/repo/frontend",
        "Claude stats session prompt",
    );

    let (alias_stdout, _) = assert_success(run_fr(temp.path(), &["--no-tui"]));
    assert!(alias_stdout.contains("codex123"));

    let (stats_stdout, _) = assert_success(run_fr(temp.path(), &["--stats", "-a", "codex"]));
    assert!(stats_stdout.contains("Total sessions          1"));
    assert!(stats_stdout.contains("codex"));
    assert!(!stats_stdout.contains("claude"));

    let (dir_stats_stdout, _) = assert_success(run_fr(temp.path(), &["--stats", "-d", "frontend"]));
    assert!(dir_stats_stdout.contains("Total sessions          1"));

    let (context_stdout, _) =
        assert_success(run_fr(temp.path(), &["--agent-context", "--limit", "5"]));
    assert!(context_stdout.starts_with("---\nname: fast-resume\n"));

    let (stdout, stderr) = assert_failure(run_fr(temp.path(), &["--images", "--no-images"]));
    assert!(stdout.is_empty());
    assert!(stderr.contains("cannot be used with"));
}

#[test]
fn incremental_refresh_after_rebuild_reparses_nothing() {
    let temp = TempDir::new().unwrap();
    write_codex_session(
        temp.path(),
        "parity-codex",
        "/repo/backend",
        "Codex parity session",
    );
    write_claude_session(
        temp.path(),
        "parity-claude",
        "/repo/backend",
        "Claude parity session prompt",
    );
    write_hermes_session(
        temp.path(),
        "parity-hermes",
        "/repo/backend",
        "Hermes parity session",
        "Hermes parity session prompt",
    );
    assert_success(run_fr(temp.path(), &["--rebuild", "--list"]));

    let output = Command::new(env!("CARGO_BIN_EXE_fr"))
        .arg("--list")
        .env_clear()
        .env("HOME", temp.path())
        .env("FAST_RESUME_TRACE_REFRESH", "1")
        .output()
        .unwrap();
    let (_, stderr) = assert_success(output);

    for agent in ["codex", "claude", "hermes"] {
        let line = stderr
            .lines()
            .find(|line| line.starts_with(&format!("refresh {agent}:")))
            .unwrap_or_else(|| panic!("missing trace for {agent}:\n{stderr}"));
        assert!(
            line.contains("changed=0") && line.contains("deleted=0"),
            "rebuild mtimes were not accepted by the incremental scan: {line}"
        );
    }
}

#[test]
fn no_refresh_serves_the_existing_index_without_scanning() {
    let temp = TempDir::new().unwrap();
    write_codex_session(temp.path(), "seen123", "/repo/backend", "Seen session");

    let (before_stdout, _) = assert_success(run_fr(temp.path(), &["--list", "--no-refresh"]));
    assert!(before_stdout.contains("No sessions found."));

    assert_success(run_fr(temp.path(), &["--list"]));
    write_codex_session(temp.path(), "unseen123", "/repo/backend", "Unseen session");

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--json", "--no-refresh"]));
    assert!(stderr.is_empty());
    assert!(stdout.contains("seen123"));
    assert!(!stdout.contains("unseen123"));

    let (stdout, stderr) = assert_failure(run_fr(temp.path(), &["--no-refresh"]));
    assert!(stdout.is_empty());
    assert!(stderr.contains("--no-refresh"));
}

#[test]
fn agent_context_exposes_the_portable_skill() {
    let temp = TempDir::new().unwrap();

    let (stdout, stderr) = assert_success(run_fr(temp.path(), &["--agent-context"]));

    assert!(stderr.is_empty());
    assert!(stdout.starts_with("---\nname: fast-resume\n"));
    assert!(stdout.contains("fr --json --limit 10"));
    assert!(stdout.contains("meta.next_offset"));
}

#[test]
fn json_empty_results_and_invalid_pagination_are_explicit() {
    let temp = TempDir::new().unwrap();

    let (empty_stdout, empty_stderr) =
        assert_success(run_fr(temp.path(), &["--json", "no-such-session"]));
    assert!(empty_stderr.is_empty());
    let empty: Value = serde_json::from_str(&empty_stdout).unwrap();
    assert_eq!(empty["sessions"], json!([]));
    assert_eq!(empty["meta"]["state"], "complete");
    assert_eq!(empty["meta"]["total"], 0);
    assert_eq!(empty["meta"]["returned"], 0);

    for args in [
        vec!["--json", "--limit", "0"],
        vec!["--json", "--limit", "invalid"],
        vec!["--json", "--all", "--limit", "2"],
        vec!["--limit", "2"],
    ] {
        let (stdout, stderr) = assert_failure(run_fr(temp.path(), &args));
        assert!(stdout.is_empty());
        assert!(!stderr.is_empty());
    }
}
