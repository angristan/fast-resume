//! Reader for sessions written by Vibe's target runtime (`session_api`).
//!
//! Vibe 3.x runs the target runtime under `<sessions_dir>/unified/<session_id>/`:
//!
//! ```text
//! meta.json                       fallback working directory and title
//! target/
//!   session.json                  runtime journal (required for Vibe to open the session)
//!   session.record.json           saved Session API snapshot (session, history, agentConfig)
//!   session.summary.json          small summary sidecar with session metadata
//!   pins.json                     persisted agent_name, active_model, reasoning_effort
//! ```
//!
//! Subagent children live alongside root sessions with `parentSessionId` set.
//! When `session.summary.json` is fresh against `session.record.json`'s stat
//! metadata, subagents are skipped without parsing the full snapshot.

use std::fs;
use std::io;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::model::{Session, file_mtime_seconds, file_timestamp, truncate_title};

use super::super::shared::{string_at, timestamp_from_ms};
use super::unified::{AUTO_APPROVE_AGENT, UnifiedParse};

const TARGET_DIRNAME: &str = "target";
const JOURNAL_FILE: &str = "session.json";
const RECORD_FILE: &str = "session.record.json";
const SUMMARY_FILE: &str = "session.summary.json";
const PINS_FILE: &str = "pins.json";
const META_FILE: &str = "meta.json";

/// Block `meta` keys set by Vibe's app server (`_session_api_projection.py`).
const INJECTED_META_KEY: &str = "vibe.injected";
const HOOK_CONTEXT_META_KEY: &str = "vibe.hookContext";
const LOOP_INSTRUCTIONS_META_KEY: &str = "vibe.loopInstructions";
const HOOK_ORIGINAL_TEXT_META_KEY: &str = "vibe.hookOriginalText";

/// Classification of a unified folder for target-runtime discovery.
pub(super) enum TargetPresence {
    /// `target/session.json` is a regular file, so Vibe treats this folder as
    /// a saved target session (even if `session.record.json` is currently
    /// missing or unreadable, in which case `parse_session` retains prior data).
    Present,
    /// No target-runtime store exists in this folder.
    Absent,
    /// Probing `target/session.json` failed with an I/O error other than
    /// `NotFound`/`NotADirectory`, so the caller must mark the scan incomplete.
    Unreadable,
}

#[derive(Deserialize)]
struct SummarySidecar {
    #[serde(rename = "sessionId")]
    session_id: String,
    session: TargetSessionMeta,
    #[serde(rename = "snapshotSize", default)]
    snapshot_size: Option<u64>,
    #[serde(rename = "snapshotIno", default)]
    snapshot_ino: Option<u64>,
    #[serde(rename = "snapshotMtimeNs", default)]
    snapshot_mtime_ns: Option<i128>,
    #[serde(rename = "snapshotCtimeNs", default)]
    snapshot_ctime_ns: Option<i128>,
}

#[derive(Deserialize)]
struct TargetRecord {
    #[serde(rename = "sessionId")]
    session_id: String,
    state: TargetRecordState,
    #[serde(rename = "agentConfig", default)]
    agent_config: Option<TargetAgentConfig>,
}

#[derive(Deserialize)]
struct TargetRecordState {
    session: TargetSessionMeta,
    #[serde(default)]
    history: Option<TargetHistory>,
}

#[derive(Deserialize)]
struct TargetSessionMeta {
    id: String,
    #[serde(rename = "parentSessionId", default)]
    parent_session_id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(rename = "createdAt", default)]
    created_at: Option<i64>,
    #[serde(rename = "updatedAt", default)]
    updated_at: Option<i64>,
}

#[derive(Deserialize)]
struct TargetHistory {
    #[serde(default)]
    items: Vec<TargetHistoryItem>,
}

#[derive(Deserialize)]
struct TargetHistoryItem {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    content: Option<Vec<TargetContentBlock>>,
}

#[derive(Deserialize)]
struct TargetContentBlock {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    meta: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize, Default)]
struct TargetAgentConfig {
    #[serde(default)]
    workdir: Option<String>,
}

#[derive(Deserialize, Default)]
struct TargetPins {
    #[serde(default)]
    agent_name: Option<String>,
}

/// Probe `target/session.json` (the file Vibe checks to discover saved target
/// sessions). Distinguishes genuine absence from permission/I/O errors so a
/// transient error marks the scan incomplete instead of dropping indexed data.
pub(super) fn probe_target_session_dir(session_dir: &Path) -> TargetPresence {
    let journal = session_dir.join(TARGET_DIRNAME).join(JOURNAL_FILE);
    match fs::metadata(&journal) {
        Ok(meta) if meta.is_file() => TargetPresence::Present,
        Ok(_) => TargetPresence::Absent,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            TargetPresence::Absent
        }
        Err(_) => TargetPresence::Unreadable,
    }
}

/// Whether `session_dir` holds a target-runtime journal (`target/session.json`).
pub(super) fn is_target_session_dir(session_dir: &Path) -> bool {
    matches!(
        probe_target_session_dir(session_dir),
        TargetPresence::Present
    )
}

/// Change marker for incremental refresh. `session.record.json` is atomically
/// replaced whenever history or session metadata changes; `pins.json` changes
/// independently when switching agents, and `meta.json` holds fallback folder
/// and title fields.
pub(super) fn session_mtime(session_dir: &Path) -> f64 {
    let target_dir = session_dir.join(TARGET_DIRNAME);
    file_mtime_seconds(&target_dir.join(RECORD_FILE))
        .max(file_mtime_seconds(&target_dir.join(PINS_FILE)))
        .max(file_mtime_seconds(&session_dir.join(META_FILE)))
}

pub(super) fn parse_session(agent: &'static str, session_dir: &Path) -> UnifiedParse {
    let Some(dir_name) = session_dir.file_name().and_then(|name| name.to_str()) else {
        return UnifiedParse::Unreadable;
    };
    let target_dir = session_dir.join(TARGET_DIRNAME);
    let record_path = target_dir.join(RECORD_FILE);
    let Ok(record_meta) = fs::metadata(&record_path) else {
        return UnifiedParse::Unreadable;
    };
    if !record_meta.is_file() {
        return UnifiedParse::Unreadable;
    }

    // Subagent children are never indexed, so incremental refresh sees them on
    // every scan. Skip them from the tiny summary sidecar when it matches the
    // current record file's stat metadata (matching harness `load_fresh_summary`).
    if let Some(summary) = read_json::<SummarySidecar>(&target_dir.join(SUMMARY_FILE))
        && summary_matches_record(&summary, dir_name, &record_meta)
        && summary.session.parent_session_id.is_some()
    {
        return UnifiedParse::Skip;
    }

    let Some(record) = read_json::<TargetRecord>(&record_path) else {
        return UnifiedParse::Unreadable;
    };
    if record.session_id != dir_name || record.state.session.id != dir_name {
        return UnifiedParse::Unreadable;
    }
    if record.state.session.parent_session_id.is_some() {
        return UnifiedParse::Skip;
    }

    // A missing `state.history` field indicates an incomplete snapshot rather
    // than an empty conversation; retain previously indexed data.
    let Some(history) = record.state.history else {
        return UnifiedParse::Unreadable;
    };

    let mut messages = Vec::new();
    let mut first_user = String::new();
    for item in &history.items {
        if item.kind != "message" {
            continue;
        }
        let role = item.role.as_deref().unwrap_or_default();
        let role_prefix = match role {
            "user" => "» ",
            "assistant" => "  ",
            _ => continue,
        };
        let Some(blocks) = item.content.as_deref() else {
            continue;
        };
        if role == "user" && is_injected_user_message(blocks) {
            continue;
        }
        for text in extract_block_texts(blocks, role == "user") {
            if role == "user" && first_user.is_empty() {
                first_user.clone_from(&text);
            }
            messages.push(format!("{role_prefix}{text}"));
        }
    }
    if messages.is_empty() {
        return UnifiedParse::Skip;
    }

    let meta = read_json::<Value>(&session_dir.join(META_FILE));
    let directory = record
        .agent_config
        .and_then(|config| config.workdir)
        .filter(|workdir| !workdir.trim().is_empty())
        .or_else(|| {
            meta.as_ref()
                .map(|m| string_at(m, &["environment", "working_directory"]))
                .filter(|workdir| !workdir.trim().is_empty())
        })
        .unwrap_or_default();

    let title = record
        .state
        .session
        .title
        .filter(|title| !title.trim().is_empty())
        .or_else(|| {
            meta.as_ref()
                .map(|m| string_at(m, &["title"]))
                .filter(|title| !title.trim().is_empty())
        })
        .unwrap_or_else(|| truncate_title(&first_user, 80, false));
    let title = if title.is_empty() {
        "Vibe session".to_string()
    } else {
        title
    };

    let timestamp = [
        record.state.session.updated_at,
        record.state.session.created_at,
    ]
    .into_iter()
    .filter_map(timestamp_from_ms)
    .max()
    .unwrap_or_else(|| file_timestamp(&record_path));

    let yolo = read_json::<TargetPins>(&target_dir.join(PINS_FILE))
        .and_then(|pins| pins.agent_name)
        .as_deref()
        == Some(AUTO_APPROVE_AGENT);

    let mut session = Session::new(
        record.session_id,
        agent,
        title,
        directory,
        timestamp,
        messages.join("\n\n"),
        messages.len(),
    );
    session.mtime = session_mtime(session_dir);
    session.yolo = yolo;
    UnifiedParse::Session(session)
}

/// Validate `session.summary.json` against `session.record.json`'s stat
/// metadata, mirroring `load_fresh_summary` in `mistralai.vibe.harness`.
fn summary_matches_record(
    summary: &SummarySidecar,
    session_id: &str,
    record_meta: &fs::Metadata,
) -> bool {
    if summary.session_id != session_id || summary.session.id != session_id {
        return false;
    }
    if summary.snapshot_size != Some(record_meta.len()) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let ino = record_meta.ino();
        if ino != 0 && summary.snapshot_ino != Some(ino) {
            return false;
        }
        let mtime_ns =
            i128::from(record_meta.mtime()) * 1_000_000_000 + i128::from(record_meta.mtime_nsec());
        let ctime_ns =
            i128::from(record_meta.ctime()) * 1_000_000_000 + i128::from(record_meta.ctime_nsec());
        if summary.snapshot_mtime_ns != Some(mtime_ns)
            || summary.snapshot_ctime_ns != Some(ctime_ns)
        {
            return false;
        }
        true
    }
    #[cfg(not(unix))]
    {
        // On non-Unix platforms `ctime`/`ino` are not available through std,
        // so fall back to reading the record instead of trusting a sidecar.
        let _ = (
            summary.snapshot_ino,
            summary.snapshot_mtime_ns,
            summary.snapshot_ctime_ns,
        );
        false
    }
}

/// Host-injected user prompts carry `meta["vibe.injected"] == true` on a text
/// block and are hidden by Vibe's projection.
fn is_injected_user_message(blocks: &[TargetContentBlock]) -> bool {
    blocks.iter().any(|block| {
        block.kind == "text"
            && block
                .meta
                .as_ref()
                .and_then(|meta| meta.get(INJECTED_META_KEY))
                .and_then(Value::as_bool)
                == Some(true)
    })
}

/// Visible text blocks of a message. For user messages, matches Vibe's
/// `_visible_user_blocks`: drops hook-context and loop-instruction blocks and
/// restores the original user text when a hook rewrote the block.
fn extract_block_texts(blocks: &[TargetContentBlock], is_user: bool) -> Vec<String> {
    let mut texts = Vec::new();
    for block in blocks {
        if block.kind != "text" {
            continue;
        }
        let text = if is_user && let Some(meta) = block.meta.as_ref() {
            if meta.get(HOOK_CONTEXT_META_KEY).and_then(Value::as_bool) == Some(true)
                || meta
                    .get(LOOP_INSTRUCTIONS_META_KEY)
                    .and_then(Value::as_bool)
                    == Some(true)
            {
                continue;
            }
            if let Some(original) = meta
                .get(HOOK_ORIGINAL_TEXT_META_KEY)
                .and_then(Value::as_str)
            {
                original
            } else {
                block.text.as_deref().unwrap_or_default()
            }
        } else {
            block.text.as_deref().unwrap_or_default()
        };
        if !text.trim().is_empty() {
            texts.push(text.to_string());
        }
    }
    texts
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::thread;
    use std::time::Duration;

    use serde_json::{Value, json};
    use tempfile::tempdir;

    use crate::adapters::vibe::VibeAdapter;
    use crate::adapters::{Adapter, KnownSessions};

    fn text_message(role: &str, text: &str) -> Value {
        json!({
            "type": "message",
            "role": role,
            "content": [{"type": "text", "text": text}],
        })
    }

    fn write_fresh_summary(target_dir: &Path, id: &str, session_obj: &Value) {
        let record_meta = fs::metadata(target_dir.join("session.record.json")).unwrap();
        let mut summary = json!({
            "sessionId": id,
            "session": session_obj,
            "hasChildren": false,
            "snapshotSize": record_meta.len(),
        });
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mtime_ns = i128::from(record_meta.mtime()) * 1_000_000_000
                + i128::from(record_meta.mtime_nsec());
            let ctime_ns = i128::from(record_meta.ctime()) * 1_000_000_000
                + i128::from(record_meta.ctime_nsec());
            summary["snapshotIno"] = json!(record_meta.ino());
            summary["snapshotMtimeNs"] = json!(mtime_ns);
            summary["snapshotCtimeNs"] = json!(ctime_ns);
        }
        fs::write(target_dir.join("session.summary.json"), summary.to_string()).unwrap();
    }

    fn write_target_session(
        sessions_dir: &Path,
        id: &str,
        parent_id: Option<&str>,
        title: Option<&str>,
        workdir: Option<&str>,
        agent_name: Option<&str>,
        items: &[Value],
    ) -> PathBuf {
        let session_dir = sessions_dir.join("unified").join(id);
        let target_dir = session_dir.join("target");
        fs::create_dir_all(&target_dir).unwrap();

        fs::write(target_dir.join("session.json"), "{}").unwrap();
        let session_obj = json!({
            "id": id,
            "rootSessionId": parent_id.unwrap_or(id),
            "parentSessionId": parent_id,
            "title": title,
            "status": "waiting",
            "createdAt": 1_798_620_000_000_i64,
            "updatedAt": 1_798_621_000_000_i64,
            "archivedAt": null,
        });
        let mut record = json!({
            "sessionId": id,
            "state": {
                "session": session_obj,
                "history": {"items": items},
            },
        });
        if let Some(dir) = workdir {
            record["agentConfig"] = json!({"workdir": dir});
        }
        fs::write(target_dir.join("session.record.json"), record.to_string()).unwrap();
        write_fresh_summary(&target_dir, id, &session_obj);

        if let Some(agent) = agent_name {
            fs::write(
                target_dir.join("pins.json"),
                json!({"agent_name": agent}).to_string(),
            )
            .unwrap();
        }
        session_dir
    }

    fn adapter(sessions_dir: &Path) -> VibeAdapter {
        VibeAdapter {
            sessions_dir: sessions_dir.to_path_buf(),
        }
    }

    #[test]
    fn parses_target_session_filters_noise_and_reads_pins() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        write_target_session(
            &sessions_dir,
            "target-1",
            None,
            Some("Storage resize"),
            Some("/work/target"),
            Some("auto-approve"),
            &[
                json!({"type": "notice", "message": "model catalogue warning"}),
                json!({
                    "type": "message",
                    "role": "user",
                    "content": [{
                        "type": "text",
                        "text": "Internal host prompt",
                        "meta": {"vibe.injected": true},
                    }],
                }),
                json!({
                    "type": "message",
                    "role": "user",
                    "content": [
                        {
                            "type": "text",
                            "text": "Hook prepended context",
                            "meta": {"vibe.hookContext": true},
                        },
                        {
                            "type": "text",
                            "text": "Loop instructions",
                            "meta": {"vibe.loopInstructions": true},
                        },
                        {
                            "type": "text",
                            "text": "Expanded prompt",
                            "meta": {"vibe.hookOriginalText": "Resize the DB"},
                        },
                        {"type": "image", "uri": "file:///tmp/screenshot.png"},
                    ],
                }),
                json!({"type": "reasoning", "text": "private thinking"}),
                json!({"type": "tool_call", "name": "bash", "arguments": {"command": "ls"}}),
                json!({"type": "tool_result", "name": "bash", "result": [{"type": "text", "text": "TOOL_MARKER"}]}),
                json!({"type": "message", "role": "context", "kind": "input", "content": [{"type": "text", "text": "Skill payload"}]}),
                text_message("assistant", "Resized the volume."),
            ],
        );

        let adapter = adapter(&sessions_dir);
        let sessions = adapter.find_sessions();

        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.id, "target-1");
        assert_eq!(session.title, "Storage resize");
        assert_eq!(session.directory, "/work/target");
        assert_eq!(session.timestamp.timestamp_millis(), 1_798_621_000_000);
        assert_eq!(session.content, "» Resize the DB\n\n  Resized the volume.");
        assert_eq!(session.message_count, 2);
        assert!(session.yolo);
        assert_eq!(
            adapter.resume_command(session, session.yolo),
            vec!["vibe", "--agent", "auto-approve", "--resume", "target-1"]
        );
    }

    #[test]
    fn falls_back_to_meta_json_for_directory_and_title() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let session_dir = write_target_session(
            &sessions_dir,
            "target-meta",
            None,
            None,
            None,
            Some("default"),
            &[text_message("user", "Check cluster health")],
        );
        fs::write(
            session_dir.join("meta.json"),
            json!({
                "session_id": "target-meta",
                "title": "Cluster health",
                "environment": {"working_directory": "/work/from-meta"},
            })
            .to_string(),
        )
        .unwrap();

        let adapter = adapter(&sessions_dir);
        let sessions = adapter.find_sessions();

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Cluster health");
        assert_eq!(sessions[0].directory, "/work/from-meta");
        assert!(!sessions[0].yolo);
        assert_eq!(
            adapter.resume_command(&sessions[0], sessions[0].yolo),
            vec!["vibe", "--resume", "target-meta"]
        );
    }

    #[test]
    fn skips_subagent_and_empty_target_sessions() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        // Subagent with a fresh summary matching a corrupt record: on Unix,
        // the summary sidecar alone is enough to skip it.
        let child = write_target_session(
            &sessions_dir,
            "child-from-summary",
            Some("root-1"),
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "Subagent task")],
        );
        fs::write(child.join("target/session.record.json"), "{").unwrap();
        write_fresh_summary(
            &child.join("target"),
            "child-from-summary",
            &json!({
                "id": "child-from-summary",
                "rootSessionId": "root-1",
                "parentSessionId": "root-1",
            }),
        );

        // Subagent without a summary sidecar is still skipped from the record.
        let child_no_summary = write_target_session(
            &sessions_dir,
            "child-from-record",
            Some("root-1"),
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "Subagent task 2")],
        );
        fs::remove_file(child_no_summary.join("target/session.summary.json")).unwrap();

        // Empty root session has no conversation messages yet.
        write_target_session(
            &sessions_dir,
            "empty-root",
            None,
            None,
            Some("/work/target"),
            None,
            &[json!({"type": "notice", "message": "startup"})],
        );

        // A folder without `target/session.json` is not openable by Vibe.
        let no_journal = write_target_session(
            &sessions_dir,
            "no-journal",
            None,
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "Orphan record")],
        );
        fs::remove_file(no_journal.join("target/session.json")).unwrap();

        write_target_session(
            &sessions_dir,
            "root-1",
            None,
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "First prompt title")],
        );

        let mut known = KnownSessions::new();
        for id in ["child-from-summary", "child-from-record", "empty-root"] {
            known.insert(("vibe".to_string(), id.to_string()), 0.0);
        }

        let scan = adapter(&sessions_dir).find_sessions_incremental(&known);

        assert_eq!(scan.new_or_modified.len(), 1);
        assert_eq!(scan.new_or_modified[0].id, "root-1");
        assert_eq!(scan.new_or_modified[0].title, "First prompt title");
        let mut deleted = scan.deleted_ids;
        deleted.sort();
        assert_eq!(
            deleted,
            ["child-from-record", "child-from-summary", "empty-root"]
        );
    }

    #[test]
    fn stale_child_summary_does_not_hide_root_session() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let session_dir = write_target_session(
            &sessions_dir,
            "stale-summary",
            None,
            Some("Root session"),
            Some("/work/target"),
            None,
            &[text_message("user", "Visible prompt")],
        );
        // Write a stale summary claiming this is a child, with mismatched stat fields.
        fs::write(
            session_dir.join("target/session.summary.json"),
            json!({
                "sessionId": "stale-summary",
                "session": {
                    "id": "stale-summary",
                    "parentSessionId": "some-parent",
                },
                "snapshotSize": 1,
                "snapshotIno": 1,
                "snapshotMtimeNs": 1,
                "snapshotCtimeNs": 1,
            })
            .to_string(),
        )
        .unwrap();

        let sessions = adapter(&sessions_dir).find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "stale-summary");
    }

    #[test]
    fn incremental_refresh_tracks_record_pins_and_meta_changes() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let session_dir = write_target_session(
            &sessions_dir,
            "live-target",
            None,
            None,
            None,
            Some("default"),
            &[text_message("user", "First prompt")],
        );
        let adapter = adapter(&sessions_dir);
        let first = adapter.find_sessions_incremental(&KnownSessions::new());
        assert_eq!(first.new_or_modified.len(), 1);
        assert!(!first.new_or_modified[0].yolo);
        let initial_mtime = first.new_or_modified[0].mtime;

        let mut known = KnownSessions::new();
        known.insert(
            ("vibe".to_string(), "live-target".to_string()),
            initial_mtime,
        );

        // Unchanged refresh re-parses nothing.
        let unchanged = adapter.find_sessions_incremental(&known);
        assert!(unchanged.new_or_modified.is_empty());
        assert!(unchanged.deleted_ids.is_empty());

        // Updating pins.json refreshes yolo state.
        thread::sleep(Duration::from_millis(20));
        fs::write(
            session_dir.join("target/pins.json"),
            json!({"agent_name": "auto-approve"}).to_string(),
        )
        .unwrap();
        let after_pins = adapter.find_sessions_incremental(&known);
        assert_eq!(after_pins.new_or_modified.len(), 1);
        assert!(after_pins.new_or_modified[0].yolo);
        assert!(after_pins.new_or_modified[0].mtime > initial_mtime);
        assert!(after_pins.deleted_ids.is_empty());
        known.insert(
            ("vibe".to_string(), "live-target".to_string()),
            after_pins.new_or_modified[0].mtime,
        );

        // Updating session.record.json refreshes conversation content.
        thread::sleep(Duration::from_millis(20));
        fs::write(
            session_dir.join("target/session.record.json"),
            json!({
                "sessionId": "live-target",
                "state": {
                    "session": {"id": "live-target", "updatedAt": 1_798_622_000_000_i64},
                    "history": {
                        "items": [
                            text_message("user", "First prompt"),
                            text_message("assistant", "Follow-up reply"),
                        ]
                    },
                },
            })
            .to_string(),
        )
        .unwrap();
        let after_record = adapter.find_sessions_incremental(&known);
        assert_eq!(after_record.new_or_modified.len(), 1);
        assert!(
            after_record.new_or_modified[0]
                .content
                .contains("Follow-up reply")
        );
        known.insert(
            ("vibe".to_string(), "live-target".to_string()),
            after_record.new_or_modified[0].mtime,
        );

        // Updating meta.json refreshes fallback title and directory.
        thread::sleep(Duration::from_millis(20));
        fs::write(
            session_dir.join("meta.json"),
            json!({
                "session_id": "live-target",
                "title": "Renamed in meta",
                "environment": {"working_directory": "/work/meta-dir"},
            })
            .to_string(),
        )
        .unwrap();
        let after_meta = adapter.find_sessions_incremental(&known);
        assert_eq!(after_meta.new_or_modified.len(), 1);
        assert_eq!(after_meta.new_or_modified[0].title, "Renamed in meta");
        assert_eq!(after_meta.new_or_modified[0].directory, "/work/meta-dir");
    }

    #[test]
    fn unreadable_or_incomplete_target_record_retains_indexed_session() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");

        let corrupt = write_target_session(
            &sessions_dir,
            "corrupt-target",
            None,
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "Prompt")],
        );
        fs::write(corrupt.join("target/session.record.json"), "{").unwrap();

        let missing_record = write_target_session(
            &sessions_dir,
            "missing-record",
            None,
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "Prompt")],
        );
        fs::remove_file(missing_record.join("target/session.record.json")).unwrap();

        let missing_history = write_target_session(
            &sessions_dir,
            "missing-history",
            None,
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "Prompt")],
        );
        fs::write(
            missing_history.join("target/session.record.json"),
            json!({
                "sessionId": "missing-history",
                "state": {
                    "session": {"id": "missing-history"},
                },
            })
            .to_string(),
        )
        .unwrap();

        let mismatched = write_target_session(
            &sessions_dir,
            "mismatched-target",
            None,
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "Prompt")],
        );
        fs::write(
            mismatched.join("target/session.record.json"),
            json!({
                "sessionId": "other-id",
                "state": {
                    "session": {"id": "other-id"},
                    "history": {"items": [text_message("user", "Prompt")]},
                },
            })
            .to_string(),
        )
        .unwrap();

        let mut known = KnownSessions::new();
        for id in [
            "corrupt-target",
            "missing-record",
            "missing-history",
            "mismatched-target",
        ] {
            known.insert(("vibe".to_string(), id.to_string()), 0.0);
        }

        let scan = adapter(&sessions_dir).find_sessions_incremental(&known);

        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn raw_stats_counts_target_session_files() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        write_target_session(
            &sessions_dir,
            "stats-target",
            None,
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "Prompt")],
        );

        let stats = adapter(&sessions_dir).raw_stats();
        assert!(stats.available);
        assert!(stats.file_count >= 1);
        assert!(stats.total_bytes > 0);
    }

    #[cfg(unix)]
    #[test]
    fn inaccessible_target_dir_does_not_delete_known_sessions() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let locked = write_target_session(
            &sessions_dir,
            "locked-target",
            None,
            None,
            Some("/work/target"),
            None,
            &[text_message("user", "Prompt")],
        );
        let target_dir = locked.join("target");
        fs::set_permissions(&target_dir, fs::Permissions::from_mode(0o000)).unwrap();

        let mut known = KnownSessions::new();
        known.insert(("vibe".to_string(), "locked-target".to_string()), 0.0);

        let scan = adapter(&sessions_dir).find_sessions_incremental(&known);

        fs::set_permissions(&target_dir, fs::Permissions::from_mode(0o700)).unwrap();

        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
    }
}
