use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::config;
use crate::model::{RawAdapterStats, Session, file_mtime_seconds, file_timestamp, truncate_title};

use super::shared::{
    IncrementalParse, build_resume_command, content_texts, incremental_parse_jsonl,
    incremental_scan, parse_timestamp_seconds, raw_stats_for_tree, string_at, text_from_part,
};
use super::{Adapter, IncrementalScan, KnownSessions, SessionCallback};

pub struct ClaudeAdapter {
    sessions_dir: PathBuf,
}

impl Default for ClaudeAdapter {
    fn default() -> Self {
        Self {
            sessions_dir: config::claude_dir(),
        }
    }
}

impl ClaudeAdapter {
    fn incremental(
        &self,
        known: &KnownSessions,
        on_session: Option<&mut SessionCallback<'_>>,
    ) -> IncrementalScan {
        incremental_scan(
            self.name(),
            known,
            self.scan_session_files().map(|files| (files, true)),
            |path| self.parse_session_incremental(path),
            on_session,
        )
    }

    #[allow(dead_code)]
    pub fn new(sessions_dir: PathBuf) -> Self {
        Self { sessions_dir }
    }

    fn parse_session(&self, path: &Path) -> Option<Session> {
        let sidecar_title = claude_sidecar_title(path).ok().flatten();
        self.parse_session_with_sidecar_title(path, sidecar_title)
    }

    fn parse_session_with_sidecar_title(
        &self,
        path: &Path,
        sidecar_title: Option<String>,
    ) -> Option<Session> {
        let file = fs::File::open(path).ok()?;
        let mut directory = String::new();
        let mut first_user_message = String::new();
        let mut custom_title = String::new();
        let mut ai_title = String::new();
        let mut messages = Vec::new();
        let mut turns = 0usize;

        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(data) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let msg_type = data.get("type").and_then(Value::as_str).unwrap_or_default();

            if msg_type == "user" {
                if directory.is_empty() {
                    directory = string_at(&data, &["cwd"]);
                }
                let content = data
                    .pointer("/message/content")
                    .cloned()
                    .unwrap_or(Value::Null);
                if is_injected_user_message(&data, &content) {
                    continue;
                }
                let mut is_human_input = false;
                match content {
                    Value::String(text) => {
                        is_human_input = true;
                        if !text.starts_with("<command") && !text.starts_with("<local-command") {
                            messages.push(format!("» {text}"));
                            if first_user_message.is_empty() && !text.trim().is_empty() {
                                first_user_message = text;
                            }
                        }
                    }
                    Value::Array(parts) => {
                        if parts
                            .first()
                            .and_then(|part| part.get("type"))
                            .and_then(Value::as_str)
                            == Some("text")
                        {
                            is_human_input = true;
                        }
                        for part in parts {
                            if let Some(text) = text_from_part(&part) {
                                messages.push(format!("» {text}"));
                                if first_user_message.is_empty() {
                                    first_user_message = text;
                                }
                            } else if let Some(text) = part.as_str() {
                                messages.push(format!("» {text}"));
                            }
                        }
                    }
                    _ => {}
                }
                if is_human_input {
                    turns += 1;
                }
            } else if msg_type == "assistant" {
                let content = data
                    .pointer("/message/content")
                    .cloned()
                    .unwrap_or(Value::Null);
                let mut has_text = false;
                for text in content_texts(&content) {
                    messages.push(format!("  {text}"));
                    has_text = true;
                }
                if has_text {
                    turns += 1;
                }
            } else if msg_type == "custom-title" {
                let title = string_at(&data, &["customTitle"]);
                if !title.trim().is_empty() {
                    custom_title = title;
                }
            } else if msg_type == "ai-title" {
                let title = string_at(&data, &["aiTitle"]);
                if !title.trim().is_empty() {
                    ai_title = title;
                }
            }
        }

        if first_user_message.is_empty() || messages.is_empty() {
            return None;
        }

        // Claude's sidecar stores the current `/rename` value separately
        // from transcripts and the session index, both of which can lag.
        let title_source = sidecar_title
            .or_else(|| (!custom_title.is_empty()).then_some(custom_title))
            .or_else(|| claude_index_title(path))
            .or_else(|| (!ai_title.is_empty()).then_some(ai_title))
            .unwrap_or(first_user_message);
        let title = truncate_title(&title_source, 100, true);
        let mut session = Session::new(
            path.file_stem()?.to_string_lossy(),
            self.name(),
            title,
            directory,
            file_timestamp(path),
            messages.join("\n\n"),
            turns,
        );
        session.mtime = file_mtime_seconds(path);
        Some(session)
    }

    fn parse_session_incremental(&self, path: &Path) -> IncrementalParse {
        let sidecar_title = match claude_sidecar_title(path) {
            Ok(title) => title,
            Err(()) => return IncrementalParse::Retain,
        };
        incremental_parse_jsonl(path, || {
            self.parse_session_with_sidecar_title(path, sidecar_title)
        })
    }

    fn scan_session_files(&self) -> Option<HashMap<String, (PathBuf, f64)>> {
        let mut current_files = HashMap::new();
        if !self.sessions_dir.exists() {
            return Some(current_files);
        }
        if !self.sessions_dir.is_dir() {
            return None;
        }
        let Ok(projects) = fs::read_dir(&self.sessions_dir) else {
            return None;
        };

        for project in projects {
            let Ok(project) = project else {
                return None;
            };
            let project_dir = project.path();
            if !project_dir.is_dir() {
                continue;
            }
            let project_index = claude_project_index(&project_dir);
            let Ok(files) = fs::read_dir(&project_dir) else {
                return None;
            };
            for file in files {
                let Ok(file) = file else {
                    return None;
                };
                let path = file.path();
                if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                    continue;
                }
                if path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("agent-"))
                {
                    continue;
                }
                let Some(session_id) = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .map(ToString::to_string)
                else {
                    continue;
                };
                let mut mtime = file_mtime_seconds(&path).max(file_mtime_seconds(
                    &project_dir.join(&session_id).join("custom-title.json"),
                ));
                if let Some((_, index_mtime)) = project_index.get(&session_id) {
                    mtime = mtime.max(*index_mtime);
                }
                current_files.insert(session_id, (path, mtime));
            }
        }

        Some(current_files)
    }
}

impl Adapter for ClaudeAdapter {
    fn name(&self) -> &'static str {
        "claude"
    }

    fn supports_yolo(&self) -> bool {
        true
    }

    fn find_sessions(&self) -> Vec<Session> {
        let Some(current_files) = self.scan_session_files() else {
            return Vec::new();
        };
        current_files
            .into_values()
            .filter_map(|(path, mtime)| {
                let mut session = self.parse_session(&path)?;
                session.mtime = mtime;
                Some(session)
            })
            .collect()
    }

    fn find_sessions_incremental(&self, known: &KnownSessions) -> IncrementalScan {
        self.incremental(known, None)
    }

    fn find_sessions_incremental_streaming(
        &self,
        known: &KnownSessions,
        on_session: &mut SessionCallback<'_>,
    ) -> IncrementalScan {
        self.incremental(known, Some(on_session))
    }

    fn resume_command(&self, session: &Session, yolo: bool) -> Vec<String> {
        build_resume_command(
            "claude",
            &["--dangerously-skip-permissions"],
            yolo,
            &["--resume"],
            &session.id,
        )
    }

    fn raw_stats(&self) -> RawAdapterStats {
        raw_stats_for_tree(self.name(), &self.sessions_dir, "jsonl")
    }
}

/// Claude Code records text it injects for the model as user entries: skill
/// bodies, image notes, and caveats carry `isMeta`, and background-task
/// reports carry `origin.kind: "task-notification"`. Older entries have no
/// `origin`, so the notification tag is the fallback.
fn is_injected_user_message(data: &Value, content: &Value) -> bool {
    if data.get("isMeta").and_then(Value::as_bool).unwrap_or(false) {
        return true;
    }
    match data.pointer("/origin/kind").and_then(Value::as_str) {
        Some(kind) => kind == "task-notification",
        None => content
            .as_str()
            .is_some_and(|text| text.starts_with("<task-notification>")),
    }
}

fn claude_sidecar_title(session_file: &Path) -> Result<Option<String>, ()> {
    let session_id = session_file.file_stem().ok_or(())?;
    let project_dir = session_file.parent().ok_or(())?;
    let path = project_dir.join(session_id).join("custom-title.json");
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let data = serde_json::from_slice::<Value>(&data).map_err(|_| ())?;
    let title = string_at(&data, &["customTitle"]);
    Ok((!title.trim().is_empty()).then(|| title.trim().to_string()))
}

fn claude_index_title(session_file: &Path) -> Option<String> {
    let session_id = session_file.file_stem()?.to_string_lossy();
    claude_project_index(session_file.parent()?)
        .get(session_id.as_ref())
        .map(|(title, _)| title.clone())
}

fn claude_project_index(project_dir: &Path) -> HashMap<String, (String, f64)> {
    let mut titles = HashMap::new();
    let index_file = project_dir.join("sessions-index.json");
    let index_mtime = file_mtime_seconds(&index_file);
    let Ok(data) = serde_json::from_slice::<Value>(&fs::read(index_file).unwrap_or_default())
    else {
        return titles;
    };
    let Some(entries) = data.get("entries").and_then(Value::as_array) else {
        return titles;
    };
    for entry in entries {
        let session_id = string_at(entry, &["sessionId"]);
        let custom_title = string_at(entry, &["customTitle"]);
        let summary = string_at(entry, &["summary"]);
        let title = if custom_title.trim().is_empty() {
            summary.trim()
        } else {
            custom_title.trim()
        };
        if session_id.is_empty() || title.is_empty() {
            continue;
        }
        let modified = parse_timestamp_seconds(&string_at(entry, &["modified"])).unwrap_or(0.0);
        let file_mtime = entry
            .get("fileMtime")
            .and_then(Value::as_f64)
            .map(|value| value / 1000.0)
            .unwrap_or(0.0);
        let mtime = index_mtime.max(modified).max(file_mtime);
        titles.insert(session_id, (title.to_string(), mtime));
    }
    titles
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use tempfile::tempdir;

    use crate::adapters::Adapter;

    use super::*;

    fn set_modified(path: &Path, seconds: u64) {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)),
            )
            .unwrap();
    }

    #[test]
    fn indexes_short_non_meta_string_user_prompts() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join("short-prompt.jsonl"),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Hi"}
                })
                .to_string(),
                json!({"type": "assistant", "message": {"content": "Hello"}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();

        let sessions = ClaudeAdapter::new(projects).find_sessions();

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Hi");
        assert!(sessions[0].content.contains("» Hi"));
    }

    fn user_record(content: serde_json::Value, extra: serde_json::Value) -> String {
        let mut record = json!({
            "parentUuid": null,
            "isSidechain": false,
            "promptId": "prompt-1",
            "type": "user",
            "message": {"role": "user", "content": content},
            "uuid": "user-1",
            "timestamp": "2026-01-01T10:00:00.000Z",
            "userType": "external",
            "entrypoint": "cli",
            "cwd": "/work/app",
            "sessionId": "session-1",
            "version": "2.1.226",
            "gitBranch": "main"
        });
        record
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        record.to_string()
    }

    fn assistant_record(text: &str) -> String {
        json!({
            "isSidechain": false,
            "type": "assistant",
            "message": {
                "type": "message",
                "role": "assistant",
                "content": [{"type": "text", "text": text}]
            },
            "uuid": "assistant-1",
            "timestamp": "2026-01-01T10:00:01.000Z",
            "cwd": "/work/app",
            "sessionId": "session-1"
        })
        .to_string()
    }

    #[test]
    fn skips_meta_user_messages() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join("meta.jsonl"),
            [
                user_record(
                    json!("<local-command-caveat>Caveat: generated by local commands.</local-command-caveat>"),
                    json!({"isMeta": true}),
                ),
                user_record(
                    json!([{"type": "text", "text": "Base directory for this skill: /skills/deploy\n\n# Deploy skill body"}]),
                    json!({"isMeta": true, "sourceToolUseID": "toolu_1"}),
                ),
                user_record(
                    json!([{"type": "text", "text": "Deploy the app [Image #1]"}, {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": ""}}]),
                    json!({"origin": {"kind": "human"}, "promptSource": "typed", "imagePasteIds": [1]}),
                ),
                user_record(
                    json!([{"type": "text", "text": "[Image: source: /cache/session-1/1.png]"}]),
                    json!({"isMeta": true}),
                ),
                user_record(
                    json!("[Image: original 2880x1800, displayed at 2000x1250.]"),
                    json!({"isMeta": true, "sourceToolUseID": "toolu_2"}),
                ),
                assistant_record("Deployed"),
            ]
            .join("\n"),
        )
        .unwrap();

        let sessions = ClaudeAdapter::new(projects).find_sessions();

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Deploy the app [Image #1]");
        assert_eq!(sessions[0].message_count, 2);
        assert!(sessions[0].content.contains("» Deploy the app"));
        for injected in ["Caveat", "Base directory", "Deploy skill body", "[Image:"] {
            assert!(
                !sessions[0].content.contains(injected),
                "indexed injected text {injected:?}"
            );
        }
    }

    #[test]
    fn skips_task_notification_user_messages() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        let notification = |id: &str| {
            format!(
                "<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n\
                 <summary>Agent finished</summary>\n<result>Subagent report {id}</result>\n\
                 </task-notification>"
            )
        };
        fs::write(
            project.join("notifications.jsonl"),
            [
                user_record(
                    json!(notification("origin")),
                    json!({"origin": {"kind": "task-notification"}, "promptSource": "system"}),
                ),
                user_record(json!(notification("legacy")), json!({})),
                user_record(
                    json!("<task-notification> tags show up in my transcript"),
                    json!({"origin": {"kind": "human"}, "promptSource": "typed"}),
                ),
                assistant_record("They are background task reports"),
            ]
            .join("\n"),
        )
        .unwrap();

        let sessions = ClaudeAdapter::new(projects).find_sessions();

        assert_eq!(sessions.len(), 1);
        assert_eq!(
            sessions[0].title,
            "<task-notification> tags show up in my transcript"
        );
        assert_eq!(sessions[0].message_count, 2);
        assert!(!sessions[0].content.contains("Subagent report"));
    }

    #[test]
    fn full_scan_mtimes_match_the_incremental_scan() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join("mtime-parity.jsonl"),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Prompt with enough characters"}
                })
                .to_string(),
                json!({"type": "assistant", "message": {"content": "Response"}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let adapter = ClaudeAdapter::new(projects);

        let full = adapter.find_sessions();
        assert_eq!(full.len(), 1);
        let known: crate::adapters::KnownSessions = full
            .iter()
            .map(|session| (("claude".to_string(), session.id.clone()), session.mtime))
            .collect();

        let scan = adapter.find_sessions_incremental(&known);

        assert!(
            scan.new_or_modified.is_empty(),
            "rebuild mtimes must satisfy the incremental scan"
        );
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn uses_sessions_index_title() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();

        fs::write(
            project.join("session-rename.jsonl"),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Original first prompt for this session"}
                })
                .to_string(),
                json!({"type": "assistant", "message": {"content": "Response"}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        fs::write(
            project.join("sessions-index.json"),
            json!({
                "version": 1,
                "entries": [{
                    "sessionId": "session-rename",
                    "summary": "Renamed Claude thread"
                }]
            })
            .to_string(),
        )
        .unwrap();

        let adapter = ClaudeAdapter::new(projects);
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Renamed Claude thread");
        assert_eq!(sessions[0].directory, "/work/app");
    }

    #[test]
    fn uses_latest_custom_title_before_index_and_ai_titles() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join("session-custom-title.jsonl"),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Original first prompt for this session"}
                })
                .to_string(),
                json!({"type": "ai-title", "aiTitle": "Generated title"}).to_string(),
                json!({"type": "custom-title", "customTitle": "First custom title"}).to_string(),
                json!({"type": "custom-title", "customTitle": ""}).to_string(),
                json!({"type": "custom-title", "customTitle": "Renamed Claude thread"}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        fs::write(
            project.join("sessions-index.json"),
            json!({
                "version": 1,
                "entries": [{
                    "sessionId": "session-custom-title",
                    "summary": "Stale generated summary"
                }]
            })
            .to_string(),
        )
        .unwrap();

        let sessions = ClaudeAdapter::new(projects).find_sessions();

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Renamed Claude thread");
    }

    #[test]
    fn sidecar_custom_title_is_authoritative_and_refreshes_incrementally() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        let session_id = "session-sidecar-title";
        fs::create_dir_all(project.join(session_id)).unwrap();
        fs::write(
            project.join(format!("{session_id}.jsonl")),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Original first prompt for this session"}
                })
                .to_string(),
                json!({"type": "custom-title", "customTitle": "Transcript title"}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        fs::write(
            project.join("sessions-index.json"),
            json!({
                "version": 1,
                "entries": [{
                    "sessionId": session_id,
                    "customTitle": "Indexed title"
                }]
            })
            .to_string(),
        )
        .unwrap();
        let sidecar = project.join(session_id).join("custom-title.json");
        fs::write(
            &sidecar,
            json!({"customTitle": "Initial sidecar title"}).to_string(),
        )
        .unwrap();
        set_modified(&sidecar, 2_000_000_000);
        let adapter = ClaudeAdapter::new(projects);

        let initial = adapter.find_sessions();

        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].title, "Initial sidecar title");
        let known: KnownSessions = initial
            .iter()
            .map(|session| (("claude".to_string(), session.id.clone()), session.mtime))
            .collect();
        fs::write(
            &sidecar,
            json!({"customTitle": "Updated sidecar title"}).to_string(),
        )
        .unwrap();
        set_modified(&sidecar, 2_000_000_100);

        let scan = adapter.find_sessions_incremental(&known);

        assert_eq!(scan.new_or_modified.len(), 1);
        assert_eq!(scan.new_or_modified[0].title, "Updated sidecar title");
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn malformed_sidecar_retains_the_indexed_session() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        let session_id = "session-malformed-sidecar";
        fs::create_dir_all(project.join(session_id)).unwrap();
        fs::write(
            project.join(format!("{session_id}.jsonl")),
            json!({
                "type": "user",
                "cwd": "/work/app",
                "message": {"content": "Keep the indexed session"}
            })
            .to_string(),
        )
        .unwrap();
        fs::write(project.join(session_id).join("custom-title.json"), "{").unwrap();
        let adapter = ClaudeAdapter::new(projects);
        let mut known = KnownSessions::new();
        known.insert(("claude".to_string(), session_id.to_string()), 0.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn refreshes_sessions_index_custom_title() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join("session-index-custom-title.jsonl"),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Original first prompt for this session"}
                })
                .to_string(),
                json!({"type": "assistant", "message": {"content": "Response"}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let index_file = project.join("sessions-index.json");
        fs::write(
            &index_file,
            json!({
                "version": 1,
                "entries": [{
                    "sessionId": "session-index-custom-title",
                    "customTitle": "Initial custom title",
                    "summary": "Stale generated summary",
                    "modified": "2030-01-01T00:00:00Z"
                }]
            })
            .to_string(),
        )
        .unwrap();
        let adapter = ClaudeAdapter::new(projects);
        let initial = adapter.find_sessions();
        assert_eq!(initial[0].title, "Initial custom title");
        let known: KnownSessions = initial
            .iter()
            .map(|session| (("claude".to_string(), session.id.clone()), session.mtime))
            .collect();

        fs::write(
            index_file,
            json!({
                "version": 1,
                "entries": [{
                    "sessionId": "session-index-custom-title",
                    "customTitle": "Updated custom title",
                    "summary": "Stale generated summary",
                    "modified": "2031-01-01T00:00:00Z"
                }]
            })
            .to_string(),
        )
        .unwrap();

        let scan = adapter.find_sessions_incremental(&known);

        assert_eq!(scan.new_or_modified.len(), 1);
        assert_eq!(scan.new_or_modified[0].title, "Updated custom title");
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn uses_ai_title_before_first_user_message() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join("session-ai-title.jsonl"),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Help me fix this bug in the login system"}
                })
                .to_string(),
                json!({
                    "type": "ai-title",
                    "aiTitle": "Fix login token validation",
                    "sessionId": "session-ai-title"
                })
                .to_string(),
                json!({"type": "assistant", "message": {"content": "On it."}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();

        let adapter = ClaudeAdapter::new(projects);
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Fix login token validation");
        assert!(sessions[0].content.contains("Help me fix this bug"));
    }

    #[test]
    fn uses_latest_non_empty_ai_title() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join("session-ai-latest.jsonl"),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Start working on something"}
                })
                .to_string(),
                json!({"type": "ai-title", "aiTitle": "First guess at the topic"}).to_string(),
                json!({"type": "ai-title", "aiTitle": ""}).to_string(),
                json!({"type": "ai-title", "aiTitle": "What the session became"}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();

        let adapter = ClaudeAdapter::new(projects);
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "What the session became");
    }

    #[test]
    fn sessions_index_title_overrides_ai_title() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join("session-rename-ai.jsonl"),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Original first prompt for this session"}
                })
                .to_string(),
                json!({"type": "ai-title", "aiTitle": "Auto-generated title"}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        fs::write(
            project.join("sessions-index.json"),
            json!({
                "version": 1,
                "entries": [{
                    "sessionId": "session-rename-ai",
                    "summary": "Renamed Claude thread"
                }]
            })
            .to_string(),
        )
        .unwrap();

        let adapter = ClaudeAdapter::new(projects);
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Renamed Claude thread");
    }

    #[test]
    fn incremental_updates_valid_rows_after_malformed_jsonl_row() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        let project = projects.join("project-a");
        fs::create_dir_all(&project).unwrap();
        fs::write(
            project.join("partial.jsonl"),
            [
                json!({
                    "type": "user",
                    "cwd": "/work/app",
                    "message": {"content": "Valid Claude prompt after malformed history"}
                })
                .to_string(),
                "{".to_string(),
                json!({"type": "assistant", "message": {"content": "Updated response"}})
                    .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let adapter = ClaudeAdapter::new(projects);
        let mut known = KnownSessions::new();
        known.insert(("claude".to_string(), "partial".to_string()), 0.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert_eq!(scan.new_or_modified.len(), 1);
        assert!(
            scan.new_or_modified[0]
                .content
                .contains("Valid Claude prompt after malformed history")
        );
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn incremental_read_dir_errors_do_not_delete_known_sessions() {
        let temp = tempdir().unwrap();
        let projects = temp.path().join("projects");
        fs::write(&projects, "not a directory").unwrap();
        let adapter = ClaudeAdapter::new(projects);
        let mut known = KnownSessions::new();
        known.insert(("claude".to_string(), "claude-1".to_string()), 1.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
    }
}
