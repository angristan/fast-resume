use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use regex::Regex;
use serde_json::Value;
use walkdir::WalkDir;

use crate::config;
use crate::model::{RawAdapterStats, Session, file_mtime_seconds, file_timestamp, truncate_title};

use super::shared::{
    IncrementalParse, SessionFileScan, build_resume_command, copilot_fallback_session_id,
    incremental_parse_jsonl, incremental_scan, raw_stats_for_tree, string_at,
};
use super::{Adapter, IncrementalScan, KnownSessions, SessionCallback};

#[derive(Debug, Clone)]
pub struct CopilotCliAdapter {
    sessions_dir: PathBuf,
}

impl Default for CopilotCliAdapter {
    fn default() -> Self {
        Self {
            sessions_dir: config::copilot_dir(),
        }
    }
}

impl Adapter for CopilotCliAdapter {
    fn name(&self) -> &'static str {
        "copilot-cli"
    }

    fn supports_yolo(&self) -> bool {
        true
    }

    fn find_sessions(&self) -> Vec<Session> {
        if !self.sessions_dir.exists() {
            return Vec::new();
        }
        WalkDir::new(&self.sessions_dir)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.path().extension().and_then(|e| e.to_str()) == Some("jsonl"))
            .filter_map(|entry| self.parse_session(entry.path()))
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
        build_resume_command("copilot", &["--yolo"], yolo, &["--resume"], &session.id)
    }

    fn raw_stats(&self) -> RawAdapterStats {
        raw_stats_for_tree(self.name(), &self.sessions_dir, "jsonl")
    }
}

impl CopilotCliAdapter {
    fn incremental(
        &self,
        known: &KnownSessions,
        on_session: Option<&mut SessionCallback<'_>>,
    ) -> IncrementalScan {
        incremental_scan(
            self.name(),
            known,
            self.scan_session_files(),
            |path| self.parse_session_incremental(path),
            on_session,
        )
    }

    fn scan_session_files(&self) -> Option<SessionFileScan> {
        let mut current_files = HashMap::new();
        let mut complete = true;
        if !self.sessions_dir.exists() {
            return Some((current_files, complete));
        }
        if !self.sessions_dir.is_dir() {
            return None;
        }

        for entry in WalkDir::new(&self.sessions_dir) {
            let Ok(entry) = entry else {
                return None;
            };
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(session_id) = self.session_id_from_file(path) else {
                complete = false;
                continue;
            };
            current_files.insert(session_id, (path.to_path_buf(), self.change_marker(path)));
        }
        Some((current_files, complete))
    }

    /// Copilot keeps session metadata in `<id>/workspace.yaml`, next to
    /// `events.jsonl` or beside a legacy top-level `<id>.jsonl` log.
    fn workspace_path(&self, path: &Path) -> PathBuf {
        if path.parent() == Some(self.sessions_dir.as_path()) {
            let stem = path.file_stem().unwrap_or_default();
            self.sessions_dir.join(stem).join("workspace.yaml")
        } else {
            path.with_file_name("workspace.yaml")
        }
    }

    /// A rename only rewrites `workspace.yaml`, so its mtime counts too.
    fn change_marker(&self, path: &Path) -> f64 {
        file_mtime_seconds(path).max(file_mtime_seconds(&self.workspace_path(path)))
    }

    fn session_id_from_file(&self, path: &Path) -> Option<String> {
        let file = fs::File::open(path).ok()?;
        let mut complete = true;
        for line in BufReader::new(file).lines() {
            let Ok(line) = line else {
                complete = false;
                continue;
            };
            if line.trim().is_empty() {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<Value>(&line) else {
                complete = false;
                continue;
            };
            if string_at(&entry, &["type"]) == "session.start" {
                let id = string_at(entry.get("data").unwrap_or(&Value::Null), &["sessionId"]);
                if !id.is_empty() {
                    return Some(id);
                }
                break;
            }
        }
        complete.then(|| copilot_fallback_session_id(path, &self.sessions_dir))
    }

    fn parse_session(&self, path: &Path) -> Option<Session> {
        // Detached maintenance runs, which Copilot hides from its resume list.
        if path.with_file_name(".detached").exists() {
            return None;
        }
        let file = fs::File::open(path).ok()?;
        let mut session_id = copilot_fallback_session_id(path, &self.sessions_dir);
        let mut directory = String::new();
        let mut first_user_message = String::new();
        let mut session_title = String::new();
        let mut messages = Vec::new();
        let mut turns = 0usize;
        let folder_re = Regex::new(r"Folder (/[^\s]+)").ok()?;

        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let msg_type = string_at(&entry, &["type"]);
            let data = entry.get("data").unwrap_or(&Value::Null);
            // Inline subagent turns, which Copilot leaves out of the main conversation.
            if !string_at(&entry, &["agentId"]).is_empty()
                || !string_at(data, &["agentId"]).is_empty()
                || !string_at(data, &["parentToolCallId"]).is_empty()
            {
                continue;
            }

            match msg_type.as_str() {
                "session.start" => {
                    if !string_at(data, &["detachedFromSpawningParentSessionId"]).is_empty() {
                        return None;
                    }
                    let id = string_at(data, &["sessionId"]);
                    if !id.is_empty() {
                        session_id = id;
                    }
                    if directory.is_empty() {
                        directory = string_at(data, &["context", "cwd"]);
                    }
                }
                "session.info" if directory.is_empty() => {
                    if string_at(data, &["infoType"]) == "folder_trust" {
                        let message = string_at(data, &["message"]);
                        if let Some(caps) = folder_re.captures(&message) {
                            directory = caps[1].to_string();
                        }
                    }
                }
                "session.title_changed" => {
                    let title = string_at(data, &["title"]);
                    if !title.trim().is_empty() {
                        session_title = title.trim().to_string();
                    }
                }
                "user.message" => {
                    let content = string_at(data, &["content"]);
                    if !content.is_empty() {
                        messages.push(format!("» {content}"));
                        turns += 1;
                        if first_user_message.is_empty() {
                            first_user_message = content;
                        }
                    }
                }
                "assistant.message" => {
                    let content = string_at(data, &["content"]);
                    if !content.is_empty() {
                        messages.push(format!("  {content}"));
                        turns += 1;
                    }
                }
                _ => {}
            }
        }

        if first_user_message.is_empty() || messages.is_empty() {
            return None;
        }

        // Copilot lists sessions by their workspace name, else the first prompt.
        let title = workspace_name(&self.workspace_path(path))
            .or((!session_title.is_empty()).then_some(session_title))
            .unwrap_or(first_user_message);
        let title = truncate_title(&title, 100, true);
        let mut session = Session::new(
            session_id,
            self.name(),
            title,
            directory,
            file_timestamp(path),
            messages.join("\n\n"),
            turns,
        );
        session.mtime = self.change_marker(path);
        Some(session)
    }

    fn parse_session_incremental(&self, path: &Path) -> IncrementalParse {
        // Detached sessions are never indexed, so every refresh sees them as
        // new. Skip them before the full-file health check.
        if path.with_file_name(".detached").exists() {
            return IncrementalParse::Delete;
        }
        incremental_parse_jsonl(path, || self.parse_session(path))
    }
}

/// The name Copilot lists a session under: `name`, set by a rename or an
/// automatic summary, or the `summary` field older versions wrote instead.
fn workspace_name(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let mut lines = text.lines().peekable();
    let (mut name, mut summary) = (None, None);
    while let Some(line) = lines.next() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let field = match key {
            "name" => &mut name,
            "summary" => &mut summary,
            _ => continue,
        };
        // Indented lines continue a multi-line value. Only summaries copied
        // from a multi-line first prompt span lines, so leave those to the
        // first-prompt fallback.
        if lines
            .peek()
            .is_some_and(|next| next.starts_with([' ', '\t']))
        {
            continue;
        }
        *field = yaml_scalar(value.trim())
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
    }
    name.or(summary)
}

/// Parses a single-line YAML string scalar: plain, 'single' or "double"
/// quoted. Other forms return None.
fn yaml_scalar(value: &str) -> Option<String> {
    if let Some(body) = value.strip_prefix('\'') {
        let body = body.strip_suffix('\'')?;
        return (!body.replace("''", "").contains('\'')).then(|| body.replace("''", "'"));
    }
    if let Some(body) = value.strip_prefix('"') {
        return yaml_double_quoted(body);
    }
    if value.starts_with(['|', '>', '[', '{', '&', '*', '!', '%', '@', '`']) {
        return None;
    }
    let value = value.split(" #").next().unwrap_or_default().trim_end();
    (!matches!(value, "~" | "null" | "Null" | "NULL")).then(|| value.to_string())
}

fn yaml_double_quoted(body: &str) -> Option<String> {
    let mut chars = body.chars();
    let mut out = String::new();
    loop {
        match chars.next()? {
            '"' => return chars.as_str().is_empty().then_some(out),
            '\\' => out.push(match chars.next()? {
                '0' => '\0',
                'a' => '\x07',
                'b' => '\x08',
                't' | '\t' => '\t',
                'n' => '\n',
                'v' => '\x0b',
                'f' => '\x0c',
                'r' => '\r',
                'e' => '\x1b',
                'N' => '\u{85}',
                '_' => '\u{a0}',
                'L' => '\u{2028}',
                'P' => '\u{2029}',
                'x' => hex_char(&mut chars, 2)?,
                'u' => hex_char(&mut chars, 4)?,
                'U' => hex_char(&mut chars, 8)?,
                escaped @ (' ' | '"' | '/' | '\\') => escaped,
                _ => return None,
            }),
            c => out.push(c),
        }
    }
}

fn hex_char(chars: &mut std::str::Chars<'_>, len: usize) -> Option<char> {
    let digits: String = chars.take(len).collect();
    if digits.len() != len || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    char::from_u32(u32::from_str_radix(&digits, 16).ok()?)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use serde_json::{Value, json};
    use tempfile::tempdir;

    use crate::adapters::Adapter;

    use super::*;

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
    fn parses_session_and_yolo_resume_command() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        write_jsonl(
            &sessions_dir.join("session.jsonl"),
            &[
                json!({"type": "session.start", "data": {"sessionId": "copilot-1", "context": {"cwd": "/work/copilot"}}}),
                json!({"type": "session.title_changed", "data": {"title": "Investigate failing test"}}),
                json!({"type": "user.message", "data": {"content": "Please fix this broken test"}}),
                json!({"type": "assistant.message", "data": {"content": "Done"}}),
            ],
        );

        let adapter = CopilotCliAdapter { sessions_dir };
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "copilot-1");
        assert_eq!(sessions[0].title, "Investigate failing test");
        assert_eq!(sessions[0].directory, "/work/copilot");
        assert_eq!(sessions[0].message_count, 2);
        assert_eq!(
            adapter.resume_command(&sessions[0], true),
            vec!["copilot", "--yolo", "--resume", "copilot-1"]
        );
    }

    fn write_workspace_session(sessions_dir: &Path, id: &str, workspace: Option<&str>) {
        let session_dir = sessions_dir.join(id);
        fs::create_dir_all(&session_dir).unwrap();
        write_jsonl(
            &session_dir.join("events.jsonl"),
            &[
                json!({"type": "session.start", "data": {"sessionId": id, "context": {"cwd": "/work/copilot"}}}),
                json!({"type": "user.message", "data": {"content": format!("Prompt for {id}")}}),
                json!({"type": "assistant.message", "data": {"content": "Done"}}),
            ],
        );
        if let Some(workspace) = workspace {
            write_workspace(&session_dir, id, workspace);
        }
    }

    fn write_workspace(session_dir: &Path, id: &str, name_fields: &str) {
        fs::write(
            session_dir.join("workspace.yaml"),
            format!(
                "id: {id}\ncwd: /work/copilot\ngit_root: /work/copilot\nrepository: octo/copilot\nhost_type: github\nbranch: main\nclient_name: github/cli\n{name_fields}\nsummary_count: 0\ncreated_at: 2026-01-02T10:00:00.000Z\nupdated_at: 2026-01-02T10:05:00.000Z\nremote_steerable: false\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn titles_follow_workspace_names() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("session-state");
        let cases = [
            (
                "renamed",
                Some("name: 'Review PR #788'\nuser_named: true"),
                "Review PR #788",
            ),
            (
                "auto-named",
                Some("name: Verify Adapter\nuser_named: false"),
                "Verify Adapter",
            ),
            (
                "escaped",
                Some(r#"name: "Fix \"login\" caf\u00e9 \\ it's done""#),
                r#"Fix "login" café \ it's done"#,
            ),
            (
                "legacy",
                Some("summary: Check Boot Branch"),
                "Check Boot Branch",
            ),
            (
                "multi-line",
                Some("name: |-\n  first line\n  second line\nuser_named: false"),
                "Prompt for multi-line",
            ),
            (
                "unterminated",
                Some("name: 'Broken\nuser_named: true"),
                "Prompt for unterminated",
            ),
            ("unnamed", Some("user_named: false"), "Prompt for unnamed"),
            ("no-workspace", None, "Prompt for no-workspace"),
        ];
        for (id, workspace, _) in cases {
            write_workspace_session(&sessions_dir, id, workspace);
        }
        write_jsonl(
            &sessions_dir.join("top-level.jsonl"),
            &[
                json!({"type": "session.start", "data": {"sessionId": "top-level"}}),
                json!({"type": "user.message", "data": {"content": "Prompt for top-level"}}),
            ],
        );
        let top_level_dir = sessions_dir.join("top-level");
        fs::create_dir_all(&top_level_dir).unwrap();
        write_workspace(
            &top_level_dir,
            "top-level",
            "name: Legacy Log\nuser_named: true",
        );
        let adapter = CopilotCliAdapter { sessions_dir };

        let titles: HashMap<_, _> = adapter
            .find_sessions()
            .into_iter()
            .map(|session| (session.id, session.title))
            .collect();

        assert_eq!(titles.len(), cases.len() + 1);
        for (id, _, title) in cases {
            assert_eq!(titles[id], title, "{id}");
        }
        assert_eq!(titles["top-level"], "Legacy Log");
    }

    #[test]
    fn workspace_rename_refreshes_title() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("session-state");
        let session_dir = sessions_dir.join("copilot-1");
        write_workspace_session(
            &sessions_dir,
            "copilot-1",
            Some("name: Review Repository\nuser_named: false"),
        );
        let adapter = CopilotCliAdapter { sessions_dir };
        let indexed = adapter.find_sessions().pop().unwrap();
        let mut known = KnownSessions::new();
        known.insert(
            ("copilot-cli".to_string(), indexed.id.clone()),
            indexed.mtime,
        );
        assert!(
            adapter
                .find_sessions_incremental(&known)
                .new_or_modified
                .is_empty()
        );

        write_workspace(
            &session_dir,
            "copilot-1",
            "name: Release Audit\nuser_named: true",
        );
        let renamed_at =
            std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(indexed.mtime + 60.0);
        fs::File::options()
            .write(true)
            .open(session_dir.join("workspace.yaml"))
            .unwrap()
            .set_modified(renamed_at)
            .unwrap();
        let scan = adapter.find_sessions_incremental(&known);

        assert_eq!(scan.new_or_modified.len(), 1);
        assert_eq!(scan.new_or_modified[0].title, "Release Audit");
        assert!(scan.new_or_modified[0].mtime > indexed.mtime);
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn skips_detached_sessions_and_inline_subagent_turns() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("session-state");
        let start = |id: &str| json!({"type": "session.start", "data": {"sessionId": id}});
        let write = |id: &str, start: Value| {
            let session_dir = sessions_dir.join(id);
            fs::create_dir_all(&session_dir).unwrap();
            write_jsonl(
                &session_dir.join("events.jsonl"),
                &[
                    start,
                    json!({"type": "user.message", "data": {"content": "Delegate a look at main.rs"}}),
                    json!({"type": "user.message", "agentId": "agent-1", "data": {"content": "Subagent task"}}),
                    json!({"type": "assistant.message", "data": {"content": "Subagent answer", "agentId": "agent-1"}}),
                    json!({"type": "assistant.message", "data": {"content": "Subagent note", "parentToolCallId": "call-1"}}),
                    json!({"type": "assistant.message", "data": {"content": "Done"}}),
                ],
            );
            session_dir
        };
        let mut main = start("main");
        // Only a parent session id marks a detached session.
        main["data"]["detachedFromSpawningParentSessionId"] = Value::Null;
        write("main", main);
        let mut detached = start("detached");
        detached["data"]["detachedFromSpawningParentSessionId"] = json!("main");
        write("detached", detached);
        // Copilot can add the marker file after the session started.
        let marked = write("marked", start("marked"));
        fs::write(marked.join(".detached"), "").unwrap();
        let adapter = CopilotCliAdapter { sessions_dir };
        // Indexed before detached sessions were skipped.
        let known: KnownSessions = [(("copilot-cli".to_string(), "detached".to_string()), 1.0)]
            .into_iter()
            .collect();

        let full = adapter.find_sessions();
        let scan = adapter.find_sessions_incremental(&known);

        for sessions in [full, scan.new_or_modified] {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id, "main");
            assert_eq!(sessions[0].message_count, 2);
            assert_eq!(
                sessions[0].content,
                "» Delegate a look at main.rs\n\n  Done"
            );
        }
        assert_eq!(scan.deleted_ids, ["detached"]);
    }

    #[test]
    fn parses_session_with_short_user_prompt() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        write_jsonl(
            &sessions_dir.join("short-prompt.jsonl"),
            &[
                json!({"type": "session.start", "data": {"sessionId": "copilot-short"}}),
                json!({"type": "user.message", "data": {"content": "Hi"}}),
                json!({"type": "assistant.message", "data": {"content": "Hello"}}),
            ],
        );

        let adapter = CopilotCliAdapter { sessions_dir };
        let sessions = adapter.find_sessions();

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "copilot-short");
        assert_eq!(sessions[0].title, "Hi");
        assert_eq!(sessions[0].message_count, 2);
    }

    #[test]
    fn incremental_updates_valid_rows_after_malformed_jsonl_row() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        let session_file = sessions_dir.join("filename-id.jsonl");
        fs::write(
            &session_file,
            [
                json!({"type": "session.start", "data": {"sessionId": "embedded-id", "context": {"cwd": "/work/copilot"}}}).to_string(),
                "{".to_string(),
                json!({"type": "user.message", "data": {"content": "Valid Copilot prompt after malformed history"}}).to_string(),
                json!({"type": "assistant.message", "data": {"content": "Updated response"}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let adapter = CopilotCliAdapter { sessions_dir };
        let mut known = KnownSessions::new();
        known.insert(("copilot-cli".to_string(), "embedded-id".to_string()), 0.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert_eq!(scan.new_or_modified.len(), 1);
        assert_eq!(scan.new_or_modified[0].id, "embedded-id");
        assert!(
            scan.new_or_modified[0]
                .content
                .contains("Valid Copilot prompt after malformed history")
        );
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn uncertain_identity_does_not_create_fallback_session() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        fs::write(
            sessions_dir.join("filename-id.jsonl"),
            [
                "{".to_string(),
                json!({"type": "user.message", "data": {"content": "Valid message without recoverable identity"}}).to_string(),
                json!({"type": "assistant.message", "data": {"content": "Response"}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let adapter = CopilotCliAdapter { sessions_dir };
        let mut known = KnownSessions::new();
        known.insert(("copilot-cli".to_string(), "embedded-id".to_string()), 0.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn incremental_walk_errors_do_not_delete_known_sessions() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::write(&sessions_dir, "not a directory").unwrap();
        let adapter = CopilotCliAdapter { sessions_dir };
        let mut known = KnownSessions::new();
        known.insert(("copilot-cli".to_string(), "copilot-1".to_string()), 1.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn malformed_file_retains_session_with_embedded_id() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        let session_file = sessions_dir.join("filename-id.jsonl");
        write_jsonl(
            &session_file,
            &[
                json!({"type": "session.start", "data": {"sessionId": "embedded-id", "context": {"cwd": "/work/copilot"}}}),
                json!({"type": "user.message", "data": {"content": "Original searchable prompt"}}),
                json!({"type": "assistant.message", "data": {"content": "Done"}}),
            ],
        );
        let adapter = CopilotCliAdapter { sessions_dir };
        let session = adapter.find_sessions().pop().unwrap();
        let mut known = KnownSessions::new();
        known.insert(
            ("copilot-cli".to_string(), session.id.clone()),
            session.mtime,
        );
        fs::write(&session_file, "{").unwrap();

        let scan = adapter.find_sessions_incremental(&known);
        let mut streamed = Vec::new();
        let streaming_scan = adapter
            .find_sessions_incremental_streaming(&known, &mut |session| streamed.push(session));

        assert_eq!(session.id, "embedded-id");
        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
        assert!(streamed.is_empty());
        assert!(streaming_scan.deleted_ids.is_empty());
    }
}
