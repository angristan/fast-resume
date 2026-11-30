use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;
use walkdir::WalkDir;

use crate::config;
use crate::model::{RawAdapterStats, Session, file_mtime_seconds, file_timestamp, truncate_title};

use super::shared::{
    IncrementalParse, SessionFileScan, build_resume_command, codex_session_id_from_path,
    content_texts, fallback_session_id, incremental_parse_jsonl, incremental_scan,
    parse_timestamp_seconds, raw_stats_for_tree, string_at,
};
use super::{Adapter, IncrementalScan, KnownSessions, SessionCallback};

#[derive(Debug, Clone)]
pub struct CodexAdapter {
    sessions_dir: PathBuf,
    session_index_file: PathBuf,
}

impl Default for CodexAdapter {
    fn default() -> Self {
        Self {
            sessions_dir: config::codex_dir(),
            session_index_file: config::codex_session_index_file(),
        }
    }
}

impl CodexAdapter {
    fn incremental(
        &self,
        known: &KnownSessions,
        on_session: Option<&mut SessionCallback<'_>>,
    ) -> IncrementalScan {
        let thread_names = self.load_thread_names();
        incremental_scan(
            self.name(),
            known,
            self.scan_session_files(),
            |path| {
                // Subagent rollouts are never indexed, so every refresh sees
                // them as new. Skip them before the full-file health check.
                if first_session_meta(path).is_some_and(|meta| is_subagent_meta(&meta)) {
                    return IncrementalParse::Delete;
                }
                incremental_parse_jsonl(path, || self.parse_session(path, &thread_names))
            },
            on_session,
        )
    }

    #[allow(dead_code)]
    pub fn new(sessions_dir: PathBuf, session_index_file: PathBuf) -> Self {
        Self {
            sessions_dir,
            session_index_file,
        }
    }

    fn parse_session(
        &self,
        path: &Path,
        thread_names: &HashMap<String, String>,
    ) -> Option<Session> {
        let file = fs::File::open(path).ok()?;
        let mut session_id = codex_session_id_from_path(path).unwrap_or_default();
        let mut directory = String::new();
        let mut messages = Vec::new();
        let mut user_prompts = Vec::new();
        let mut response_user_prompts = Vec::new();
        let mut yolo = false;
        let mut seen_meta = false;

        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(data) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let msg_type = string_at(&data, &["type"]);
            let payload = data.get("payload").unwrap_or(&Value::Null);

            match msg_type.as_str() {
                "session_meta" => {
                    if !seen_meta && is_subagent_meta(payload) {
                        return None;
                    }
                    seen_meta = true;
                    if session_id.is_empty() {
                        session_id = string_at(payload, &["id"]);
                    }
                    if directory.is_empty() {
                        directory = string_at(payload, &["cwd"]);
                    }
                }
                "turn_context" => {
                    let approval = string_at(payload, &["approval_policy"]);
                    let sandbox = payload
                        .get("sandbox_policy")
                        .and_then(|policy| policy.get("type").or_else(|| policy.get("mode")))
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if approval == "never" && sandbox == "danger-full-access" {
                        yolo = true;
                    }
                }
                "response_item" => {
                    let role = string_at(payload, &["role"]);
                    if role == "user" || role == "assistant" {
                        let role_prefix = if role == "user" { "» " } else { "  " };
                        if let Some(content) = payload.get("content") {
                            let texts = if role == "user" {
                                user_message_texts(content)
                            } else {
                                content_texts(content)
                            };
                            if role == "user"
                                && texts.iter().any(|text| is_injected_user_text(text))
                            {
                                continue;
                            }
                            for text in texts {
                                if role == "user" && string_at(payload, &["type"]) == "message" {
                                    response_user_prompts.push(text.clone());
                                }
                                messages.push(format!("{role_prefix}{text}"));
                            }
                        }
                    }
                }
                "event_msg" => match string_at(payload, &["type"]).as_str() {
                    "user_message" => {
                        let message = string_at(payload, &["message"]);
                        if !message.is_empty() {
                            messages.push(format!("» {message}"));
                            user_prompts.push(message);
                        }
                    }
                    "agent_reasoning" => {
                        let text = string_at(payload, &["text"]);
                        if !text.is_empty() {
                            messages.push(format!("  {text}"));
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }

        if session_id.is_empty() {
            session_id = fallback_session_id(path);
        }
        if user_prompts.is_empty() {
            user_prompts = response_user_prompts;
        }
        if user_prompts.is_empty() {
            return None;
        }
        let turns = user_prompts.len();

        let title_source = thread_names
            .get(&session_id)
            .cloned()
            .unwrap_or_else(|| user_prompts[0].clone());
        let mut session = Session::new(
            session_id,
            self.name(),
            truncate_title(&title_source, 80, false),
            directory,
            file_timestamp(path),
            messages.join("\n\n"),
            turns,
        );
        session.mtime = file_mtime_seconds(path);
        session.yolo = yolo;
        Some(session)
    }

    fn load_thread_index(&self) -> HashMap<String, (String, f64)> {
        let index_mtime = file_mtime_seconds(&self.session_index_file);
        let Ok(file) = fs::File::open(&self.session_index_file) else {
            return HashMap::new();
        };
        let mut out = HashMap::new();
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(data) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let id = string_at(&data, &["id"]);
            let thread_name = string_at(&data, &["thread_name"]);
            if !id.is_empty() && !thread_name.trim().is_empty() {
                let updated_at = string_at(&data, &["updated_at"]);
                let mtime = parse_timestamp_seconds(&updated_at).unwrap_or(index_mtime);
                out.insert(id, (thread_name.trim().to_string(), mtime));
            }
        }
        out
    }

    fn load_thread_names(&self) -> HashMap<String, String> {
        self.load_thread_index()
            .into_iter()
            .map(|(id, (thread_name, _))| (id, thread_name))
            .collect()
    }

    fn session_id_from_file(&self, path: &Path) -> String {
        if let Some(session_id) = codex_session_id_from_path(path) {
            return session_id;
        }
        first_session_meta(path)
            .map(|meta| string_at(&meta, &["id"]))
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| fallback_session_id(path))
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

        let thread_index = self.load_thread_index();
        for entry in WalkDir::new(&self.sessions_dir) {
            let Ok(entry) = entry else {
                complete = false;
                continue;
            };
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let session_id = self.session_id_from_file(path);
            let mut mtime = file_mtime_seconds(path);
            if let Some((_, index_mtime)) = thread_index.get(&session_id) {
                mtime = mtime.max(*index_mtime);
            }
            current_files.insert(session_id, (path.to_path_buf(), mtime));
        }
        Some((current_files, complete))
    }
}

impl Adapter for CodexAdapter {
    fn name(&self) -> &'static str {
        "codex"
    }

    fn supports_yolo(&self) -> bool {
        true
    }

    fn find_sessions(&self) -> Vec<Session> {
        let Some((current_files, _)) = self.scan_session_files() else {
            return Vec::new();
        };
        let thread_names = self.load_thread_names();
        current_files
            .into_values()
            .filter_map(|(path, mtime)| {
                let mut session = self.parse_session(&path, &thread_names)?;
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
            "codex",
            &["--dangerously-bypass-approvals-and-sandbox"],
            yolo,
            &["resume"],
            &session.id,
        )
    }

    fn raw_stats(&self) -> RawAdapterStats {
        raw_stats_for_tree(self.name(), &self.sessions_dir, "jsonl")
    }
}

/// Payload of the rollout's own `session_meta`. Later ones can be copied from
/// fork history.
fn first_session_meta(path: &Path) -> Option<Value> {
    let file = fs::File::open(path).ok()?;
    BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str::<Value>(&line).ok())
        .find(|data| string_at(data, &["type"]) == "session_meta")
        .and_then(|mut data| data.get_mut("payload").map(Value::take))
}

/// Reviews, guardian checks, and spawned threads, which `codex resume` does not list.
fn is_subagent_meta(meta: &Value) -> bool {
    meta.pointer("/source/subagent").is_some()
}

/// Start and end markers of context that Codex injects as user messages.
/// Mirrors Codex's `CONTEXTUAL_USER_FRAGMENT_MATCHERS`, plus the legacy
/// `<user_instructions>` wrapper and the `<user_action>` review summary that
/// Codex records after `/review`.
const INJECTED_USER_MARKERS: &[(&str, &str)] = &[
    ("# AGENTS.md instructions", "</INSTRUCTIONS>"),
    ("<user_instructions>", "</user_instructions>"),
    ("<environment_context>", "</environment_context>"),
    ("<skill>", "</skill>"),
    ("<user_shell_command>", "</user_shell_command>"),
    ("<turn_aborted>", "</turn_aborted>"),
    ("<subagent_notification>", "</subagent_notification>"),
    (
        "<agent_message_board_notification>",
        "</agent_message_board_notification>",
    ),
    ("<codex_internal_context", "</codex_internal_context>"),
    ("<goal_context>", "</goal_context>"),
    ("<recommended_plugins>", "</recommended_plugins>"),
    ("<hook_prompt", "</hook_prompt>"),
    ("<user_action>", "</user_action>"),
    (
        "Warning: apply_patch was requested via ",
        "Use the apply_patch tool instead of exec_command.",
    ),
];

const INJECTED_USER_PREFIXES: &[&str] = &[
    "Warning: The maximum number of unified exec processes you can keep open is",
    "Warning: Your account was flagged for potentially high-risk cyber activity",
];

fn is_injected_user_text(text: &str) -> bool {
    let text = text.trim();
    let has_marker = |marker: &str, at_start: bool| {
        let candidate = if at_start {
            text.get(..marker.len())
        } else {
            text.len()
                .checked_sub(marker.len())
                .and_then(|start| text.get(start..))
        };
        candidate.is_some_and(|candidate| candidate.eq_ignore_ascii_case(marker))
    };
    INJECTED_USER_MARKERS
        .iter()
        .any(|(start, end)| has_marker(start, true) && has_marker(end, false))
        || INJECTED_USER_PREFIXES
            .iter()
            .any(|prefix| text.starts_with(prefix))
        || text
            .strip_prefix("<external_")
            .and_then(|rest| rest.split_once('>'))
            .is_some_and(|(key, rest)| rest.ends_with(&format!("</external_{key}>")))
}

/// Texts of a user message without the labels that Codex wraps around a
/// pasted image, as in Codex's `user_input_parts`. A message that only holds a
/// labeled image reads as `[Image]`, like Codex's thread preview.
fn user_message_texts(content: &Value) -> Vec<String> {
    let Some(parts) = content.as_array() else {
        return content_texts(content);
    };
    let is_image = |index: Option<usize>| {
        index
            .and_then(|index| parts.get(index))
            .is_some_and(|part| string_at(part, &["type"]) == "input_image")
    };
    let mut has_labeled_image = false;
    let unlabeled = parts
        .iter()
        .enumerate()
        .filter(|(index, part)| {
            if string_at(part, &["type"]) != "input_text" {
                return true;
            }
            let text = string_at(part, &["text"]);
            let opens_image = is_image(index.checked_add(1))
                && (text == "<image>" || (text.starts_with("<image name=") && text.ends_with('>')));
            let closes_image = is_image(index.checked_sub(1)) && text == "</image>";
            has_labeled_image |= opens_image || closes_image;
            !opens_image && !closes_image
        })
        .map(|(_, part)| part.clone())
        .collect();
    let texts = content_texts(&Value::Array(unlabeled));
    if has_labeled_image && texts.iter().all(|text| text.trim().is_empty()) {
        return vec!["[Image]".to_string()];
    }
    texts
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use serde_json::{Value, json};
    use tempfile::tempdir;

    use crate::adapters::{Adapter, KnownSessions};
    use crate::model::file_mtime_seconds;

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
    fn full_scan_mtimes_match_the_incremental_scan() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/06/21")).unwrap();
        write_jsonl(
            &sessions_dir.join("2026/06/21/rollout-2026-06-21T10-00-00-parity.jsonl"),
            &[
                json!({"type": "session_meta", "payload": {"id": "parity1", "cwd": "/work/app"}}),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Prompt"}}),
            ],
        );
        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));

        let full = adapter.find_sessions();
        assert_eq!(full.len(), 1);
        let known: KnownSessions = full
            .iter()
            .map(|session| (("codex".to_string(), session.id.clone()), session.mtime))
            .collect();

        let scan = adapter.find_sessions_incremental(&known);

        assert!(
            scan.new_or_modified.is_empty(),
            "rebuild mtimes must satisfy the incremental scan"
        );
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn skips_subagent_rollouts_but_keeps_forks() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let day_dir = sessions_dir.join("2026/06/21");
        fs::create_dir_all(&day_dir).unwrap();
        let review = json!({"id": "review", "source": {"subagent": "review"}});
        for (id, metas) in [
            ("main", vec![json!({"id": "main", "source": "cli"})]),
            // A fork keeps a user source and copies the review's meta after its own.
            (
                "fork",
                vec![
                    json!({"id": "fork", "source": "cli", "forked_from_id": "review"}),
                    review.clone(),
                ],
            ),
            ("review", vec![review]),
            (
                "guardian",
                vec![json!({"id": "guardian", "source": {"subagent": {"other": "guardian"}}})],
            ),
        ] {
            let mut rows: Vec<_> = metas
                .into_iter()
                .map(|meta| json!({"type": "session_meta", "payload": meta}))
                .collect();
            rows.push(json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Prompt"}}));
            write_jsonl(
                &day_dir.join(format!("rollout-2026-06-21T10-00-00-{id}.jsonl")),
                &rows,
            );
        }
        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        // Indexed before subagent sessions were skipped; the stale mtime forces a re-read.
        let known: KnownSessions = [(("codex".to_string(), "review".to_string()), 1.0)]
            .into_iter()
            .collect();

        let full = adapter.find_sessions();
        let scan = adapter.find_sessions_incremental(&known);

        for sessions in [full, scan.new_or_modified] {
            let mut ids: Vec<_> = sessions.into_iter().map(|session| session.id).collect();
            ids.sort();
            assert_eq!(ids, ["fork", "main"]);
        }
        assert_eq!(scan.deleted_ids, ["review"]);
    }

    #[test]
    fn uses_thread_name_and_detects_yolo() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/06/21")).unwrap();
        let session_file = sessions_dir.join("2026/06/21/rollout-2026-06-21T10-00-00-test.jsonl");
        write_jsonl(
            &session_file,
            &[
                json!({"type": "session_meta", "payload": {"id": "abc123", "cwd": "/work/zeno"}}),
                json!({
                    "type": "turn_context",
                    "payload": {
                        "cwd": "/work/zeno",
                        "approval_policy": "never",
                        "sandbox_policy": {"type": "danger-full-access"},
                        "model": "gpt-5.5",
                        "effort": "high",
                        "summary": "auto"
                    }
                }),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Original prompt"}}),
                json!({
                    "type": "response_item",
                    "payload": {
                        "role": "user",
                        "content": [{"text": "<environment_context>skip me</environment_context>"}]
                    }
                }),
                json!({"type": "response_item", "payload": {"role": "assistant", "content": [{"text": "Answer"}]}}),
            ],
        );
        let session_index = temp.path().join("session_index.jsonl");
        fs::write(
            &session_index,
            json!({"id": "abc123", "thread_name": "Renamed Codex thread"}).to_string(),
        )
        .unwrap();

        let adapter = CodexAdapter::new(sessions_dir, session_index);
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "Renamed Codex thread");
        assert_eq!(sessions[0].message_count, 1);
        assert!(sessions[0].yolo);
        assert!(!sessions[0].content.contains("<environment_context>"));
        assert_eq!(
            adapter.resume_command(&sessions[0], true),
            vec![
                "codex",
                "--dangerously-bypass-approvals-and-sandbox",
                "resume",
                "abc123"
            ]
        );
    }

    #[test]
    fn yolo_requires_never_approval_and_danger_full_access() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let day_dir = sessions_dir.join("2026/06/21");
        fs::create_dir_all(&day_dir).unwrap();
        let workspace_write = json!({
            "type": "workspace-write",
            "network_access": false,
            "exclude_tmpdir_env_var": false,
            "exclude_slash_tmp": false
        });
        let cases = [
            ("full", "never", json!({"type": "danger-full-access"}), true),
            (
                "legacy",
                "never",
                json!({"mode": "danger-full-access"}),
                true,
            ),
            ("exec", "never", json!({"type": "read-only"}), false),
            ("workspace", "never", workspace_write.clone(), false),
            (
                "prompted",
                "on-request",
                json!({"type": "danger-full-access"}),
                false,
            ),
            ("default", "on-request", workspace_write, false),
        ];
        for (id, approval, sandbox, _) in &cases {
            write_jsonl(
                &day_dir.join(format!("rollout-2026-06-21T10-00-00-{id}.jsonl")),
                &[
                    json!({"type": "session_meta", "payload": {"id": id, "cwd": "/work/app"}}),
                    json!({
                        "type": "turn_context",
                        "payload": {
                            "cwd": "/work/app",
                            "approval_policy": approval,
                            "sandbox_policy": sandbox,
                            "model": "gpt-5.5",
                            "effort": "high",
                            "summary": "auto"
                        }
                    }),
                    json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Prompt"}}),
                ],
            );
        }

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let yolo: HashMap<_, _> = adapter
            .find_sessions()
            .into_iter()
            .map(|session| (session.id, session.yolo))
            .collect();

        for (id, approval, sandbox, expected) in cases {
            assert_eq!(
                yolo.get(id),
                Some(&expected),
                "{approval} with {sandbox} should have yolo={expected}"
            );
        }
    }

    #[test]
    fn turn_count_uses_human_user_messages() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/06/21")).unwrap();
        let session_file = sessions_dir.join("2026/06/21/rollout-test123.jsonl");
        write_jsonl(
            &session_file,
            &[
                json!({"type": "session_meta", "payload": {"id": "test123", "cwd": "/work/app"}}),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": "First prompt"}}),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Second prompt"}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Replay of first prompt"}]}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "First answer"}]}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Replay after compaction"}]}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Second answer"}]}}),
            ],
        );

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].message_count, 2);
    }

    #[test]
    fn indexes_user_response_items_without_legacy_user_events() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/06/21")).unwrap();
        let session_file = sessions_dir.join("2026/06/21/rollout-modern.jsonl");
        write_jsonl(
            &session_file,
            &[
                json!({"type": "session_meta", "payload": {"id": "modern", "cwd": "/work/app"}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "First modern prompt"}]}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "First modern answer"}]}}),
                json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Second modern prompt"}]}}),
            ],
        );

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let sessions = adapter.find_sessions();

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "First modern prompt");
        assert_eq!(sessions[0].message_count, 2);
        assert!(sessions[0].content.contains("First modern answer"));
    }

    fn user_item(texts: &[&str]) -> Value {
        let content: Vec<_> = texts
            .iter()
            .map(|text| json!({"type": "input_text", "text": text}))
            .collect();
        json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": content}})
    }

    fn assistant_item(text: &str) -> Value {
        json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": text}]}})
    }

    const AGENTS_MD: &str = "# AGENTS.md instructions for /work/app\n\n<INSTRUCTIONS>\n- Use app/Actions for backend code.\n\n</INSTRUCTIONS>";
    const ENVIRONMENT: &str = "<environment_context>\n  <cwd>/work/app</cwd>\n  <shell>zsh</shell>\n</environment_context>";
    const REVIEW_SUMMARY: &str = "<user_action>\n  <context>User initiated a review task. Here's the full review output from reviewer model. User may select one or more comments to resolve.</context>\n  <action>review</action>\n  <results>\n  No regressions found.\n  </results>\n  </user_action>";

    #[test]
    fn skips_injected_user_context_in_response_items() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/06/21")).unwrap();
        write_jsonl(
            &sessions_dir.join("2026/06/21/rollout-2026-06-21T10-00-00-injected.jsonl"),
            &[
                json!({"type": "session_meta", "payload": {"id": "injected", "cwd": "/work/app", "cli_version": "0.65.0", "source": "cli"}}),
                user_item(&[AGENTS_MD]),
                user_item(&[ENVIRONMENT]),
                user_item(&["hi"]),
                assistant_item("Hi! What can I do for you in this repo?"),
                user_item(&[
                    "<turn_aborted>\n  <turn_id>4</turn_id>\n  <reason>interrupted</reason>\n</turn_aborted>",
                ]),
                user_item(&[
                    "<user_shell_command>\n<command>\nls\n</command>\n<result>\nExit code: 0\n</result>\n</user_shell_command>",
                ]),
                user_item(&[
                    "<skill>\n<name>pdf</name>\n<path>/skills/pdf/SKILL.md</path>\n---\nname: pdf\n\n</skill>",
                ]),
                user_item(&[
                    "<subagent_notification>\n{\"agent_path\":\"019d\",\"status\":\"shutdown\"}\n</subagent_notification>",
                ]),
                user_item(&[
                    "<external_codex_apps_open_page>{\"page_id\":null}</external_codex_apps_open_page>",
                ]),
                user_item(&[
                    "Warning: apply_patch was requested via exec_command. Use the apply_patch tool instead of exec_command.",
                ]),
                user_item(&[
                    "<recommended_plugins>\n- Teams (teams@openai-curated-remote)\n</recommended_plugins>",
                    AGENTS_MD,
                    ENVIRONMENT,
                ]),
                user_item(&["<skill> tags break the parser"]),
                user_item(&[REVIEW_SUMMARY]),
                assistant_item("No regressions found in the diff."),
            ],
        );

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let sessions = adapter.find_sessions();

        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.title, "hi");
        assert_eq!(session.message_count, 2);
        assert!(session.content.contains("» <skill> tags break the parser"));
        assert!(
            session
                .content
                .contains("No regressions found in the diff.")
        );
        for injected in [
            "AGENTS.md",
            "<environment_context>",
            "<turn_aborted>",
            "<user_shell_command>",
            "SKILL.md",
            "<subagent_notification>",
            "<external_codex_apps_open_page>",
            "Warning: apply_patch",
            "<recommended_plugins>",
            "<user_action>",
        ] {
            assert!(!session.content.contains(injected), "indexed {injected}");
        }
    }

    #[test]
    fn skips_sessions_with_only_injected_user_context() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let day_dir = sessions_dir.join("2025/12/09");
        fs::create_dir_all(&day_dir).unwrap();
        write_jsonl(
            &day_dir.join("rollout-2025-12-09T10-00-00-legacy.jsonl"),
            &[
                json!({"type": "session_meta", "payload": {"id": "legacy", "cwd": "/work/app", "cli_version": "0.47.0", "source": "cli"}}),
                user_item(&[
                    "<user_instructions>\n\n- Use app/Actions for backend code.\n\n\n</user_instructions>",
                ]),
                user_item(&[ENVIRONMENT]),
            ],
        );
        write_jsonl(
            &day_dir.join("rollout-2025-12-09T11-00-00-review.jsonl"),
            &[
                json!({"type": "session_meta", "payload": {"id": "review", "cwd": "/work/app", "cli_version": "0.66.0", "source": "cli"}}),
                user_item(&[AGENTS_MD]),
                user_item(&[ENVIRONMENT]),
                user_item(&[REVIEW_SUMMARY]),
                assistant_item("No regressions found in the diff."),
            ],
        );
        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let known: KnownSessions = ["legacy", "review"]
            .into_iter()
            .map(|id| (("codex".to_string(), id.to_string()), 0.0))
            .collect();

        let full = adapter.find_sessions();
        let scan = adapter.find_sessions_incremental(&known);

        assert!(full.is_empty());
        assert!(scan.new_or_modified.is_empty());
        let mut deleted = scan.deleted_ids;
        deleted.sort();
        assert_eq!(deleted, ["legacy", "review"]);
    }

    fn user_parts(parts: Vec<Value>) -> Value {
        json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": parts}})
    }

    fn text_part(text: &str) -> Value {
        json!({"type": "input_text", "text": text})
    }

    fn image_part() -> Value {
        json!({"type": "input_image", "image_url": "data:image/png;base64,iVBORw0KGgo=", "detail": "high"})
    }

    const IMAGE_LABEL: &str = r#"<image name=[Image #1] path="/tmp/codex-clipboard-a1b2.png">"#;

    #[test]
    fn strips_pasted_image_labels_from_user_messages() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/07/12")).unwrap();
        write_jsonl(
            &sessions_dir.join("2026/07/12/rollout-2026-07-12T10-00-00-pasted.jsonl"),
            &[
                json!({"type": "session_meta", "payload": {"id": "pasted", "cwd": "/work/app", "cli_version": "0.144.1", "source": "cli"}}),
                user_item(&[AGENTS_MD, ENVIRONMENT]),
                user_parts(vec![
                    text_part(IMAGE_LABEL),
                    image_part(),
                    text_part("</image>"),
                    text_part("[Image #1] why is the chart empty?"),
                ]),
                assistant_item("The query filters out every row."),
                user_parts(vec![
                    text_part("is this one better?\n"),
                    text_part("<image>"),
                    image_part(),
                    text_part("</image>"),
                ]),
                user_item(&["<image>"]),
            ],
        );

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let sessions = adapter.find_sessions();

        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.title, "[Image #1] why is the chart empty?");
        assert_eq!(session.message_count, 3);
        assert!(session.content.contains("» is this one better?"));
        assert!(session.content.contains("» <image>"));
        for label in ["<image name=", "codex-clipboard-a1b2.png", "</image>"] {
            assert!(!session.content.contains(label), "indexed {label}");
        }
    }

    #[test]
    fn titles_image_only_user_messages_as_image() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/05/01")).unwrap();
        write_jsonl(
            &sessions_dir.join("2026/05/01/rollout-2026-05-01T10-00-00-image-only.jsonl"),
            &[
                json!({"type": "session_meta", "payload": {"id": "image-only", "cwd": "/work/app", "cli_version": "0.128.0", "source": "vscode"}}),
                user_parts(vec![
                    text_part("\n"),
                    text_part("<image>"),
                    image_part(),
                    text_part("</image>"),
                ]),
                user_parts(vec![
                    text_part(IMAGE_LABEL),
                    image_part(),
                    text_part("</image>"),
                ]),
                user_item(&["what changed between them?"]),
            ],
        );

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let sessions = adapter.find_sessions();

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].title, "[Image]");
        assert_eq!(sessions[0].message_count, 3);
    }

    #[test]
    fn keeps_initial_session_meta_identity() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/06/21")).unwrap();
        let session_file = sessions_dir.join("2026/06/21/rollout-first-id.jsonl");
        write_jsonl(
            &session_file,
            &[
                json!({"type": "session_meta", "payload": {"id": "first-id", "cwd": "/work/first"}}),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Original prompt"}}),
                json!({"type": "session_meta", "payload": {"id": "replayed-id", "cwd": "/work/replayed"}}),
                json!({"type": "response_item", "payload": {"role": "assistant", "content": [{"text": "Answer"}]}}),
            ],
        );

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "first-id");
        assert_eq!(sessions[0].directory, "/work/first");

        let mut known = KnownSessions::new();
        known.insert(
            ("codex".to_string(), "first-id".to_string()),
            file_mtime_seconds(&session_file),
        );
        let scan = adapter.find_sessions_incremental(&known);
        assert_eq!(scan.new_or_modified.len(), 0);
        assert_eq!(scan.deleted_ids.len(), 0);
    }

    #[test]
    fn incremental_uses_session_index_mtime() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/06/21")).unwrap();
        let session_file = sessions_dir.join("2026/06/21/rollout-test123.jsonl");
        write_jsonl(
            &session_file,
            &[
                json!({"type": "session_meta", "payload": {"id": "test123", "cwd": "/work/app"}}),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Original prompt"}}),
                json!({"type": "response_item", "payload": {"role": "assistant", "content": [{"text": "Answer"}]}}),
            ],
        );
        let session_index = temp.path().join("session_index.jsonl");
        fs::write(
            &session_index,
            json!({
                "id": "test123",
                "thread_name": "Renamed from index",
                "updated_at": "2030-01-01T00:00:00Z"
            })
            .to_string(),
        )
        .unwrap();

        let adapter = CodexAdapter::new(sessions_dir, session_index);
        let file_mtime = file_mtime_seconds(&session_file);
        let mut known = KnownSessions::new();
        known.insert(("codex".to_string(), "test123".to_string()), file_mtime);

        let scan = adapter.find_sessions_incremental(&known);
        assert_eq!(scan.new_or_modified.len(), 1);
        assert_eq!(scan.new_or_modified[0].title, "Renamed from index");
        assert!(scan.new_or_modified[0].mtime > file_mtime);

        let mut refreshed_known = KnownSessions::new();
        refreshed_known.insert(
            ("codex".to_string(), "test123".to_string()),
            scan.new_or_modified[0].mtime,
        );
        let unchanged = adapter.find_sessions_incremental(&refreshed_known);
        assert!(unchanged.new_or_modified.is_empty());
        assert!(unchanged.deleted_ids.is_empty());
    }

    #[test]
    fn incremental_updates_valid_rows_after_malformed_jsonl_row() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let day_dir = sessions_dir.join("2026/06/21");
        fs::create_dir_all(&day_dir).unwrap();
        let session_file = day_dir.join("rollout-partial.jsonl");
        fs::write(
            &session_file,
            [
                json!({"type": "session_meta", "payload": {"id": "partial", "cwd": "/work/codex"}}).to_string(),
                "{".to_string(),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Valid prompt after malformed history"}}).to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let mut known = KnownSessions::new();
        known.insert(("codex".to_string(), "partial".to_string()), 0.0);

        let scan = adapter.find_sessions_incremental(&known);
        let mut emitted = Vec::new();
        let streaming_scan = adapter
            .find_sessions_incremental_streaming(&known, &mut |session| emitted.push(session));

        assert_eq!(scan.new_or_modified.len(), 1);
        assert!(
            scan.new_or_modified[0]
                .content
                .contains("Valid prompt after malformed history")
        );
        assert!(scan.deleted_ids.is_empty());
        assert_eq!(emitted.len(), 1);
        assert_eq!(streaming_scan.new_or_modified.len(), 1);
        assert!(streaming_scan.deleted_ids.is_empty());
    }

    #[test]
    fn incremental_retains_trailing_partial_row_until_completion() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let day_dir = sessions_dir.join("2026/06/21");
        fs::create_dir_all(&day_dir).unwrap();
        let session_file = day_dir.join("rollout-partial-tail.jsonl");
        let metadata = json!({
            "type": "session_meta",
            "payload": {"id": "partial-tail", "cwd": "/work/codex"}
        })
        .to_string();
        let user_message = json!({
            "type": "event_msg",
            "payload": {
                "type": "user_message",
                "message": "Prompt written before trailing partial row"
            }
        })
        .to_string();
        fs::write(
            &session_file,
            [metadata.clone(), user_message.clone(), "{".to_string()].join("\n"),
        )
        .unwrap();
        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let mut known = KnownSessions::new();
        known.insert(("codex".to_string(), "partial-tail".to_string()), 0.0);

        let partial_scan = adapter.find_sessions_incremental(&known);

        assert!(partial_scan.new_or_modified.is_empty());
        assert!(partial_scan.deleted_ids.is_empty());

        fs::write(
            &session_file,
            [
                metadata,
                user_message,
                json!({
                    "type": "response_item",
                    "payload": {"role": "assistant", "content": [{"text": "Completed row"}]}
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .unwrap();
        let completed_scan = adapter.find_sessions_incremental(&known);

        assert_eq!(completed_scan.new_or_modified.len(), 1);
        assert!(
            completed_scan.new_or_modified[0]
                .content
                .contains("Completed row")
        );
        assert!(completed_scan.deleted_ids.is_empty());
    }

    #[test]
    fn incremental_retains_malformed_changed_file() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/06/21")).unwrap();
        let session_file = sessions_dir.join("2026/06/21/rollout-malformed.jsonl");
        fs::write(&session_file, "{").unwrap();

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let mut known = KnownSessions::new();
        known.insert(("codex".to_string(), "malformed".to_string()), 0.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());

        let mut emitted = Vec::new();
        let mut on_session = |session| emitted.push(session);
        let streaming_scan = adapter.find_sessions_incremental_streaming(&known, &mut on_session);
        assert!(emitted.is_empty());
        assert!(streaming_scan.new_or_modified.is_empty());
        assert!(streaming_scan.deleted_ids.is_empty());
    }

    #[test]
    fn malformed_file_does_not_block_other_incremental_updates() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        let day_dir = sessions_dir.join("2026/06/21");
        fs::create_dir_all(&day_dir).unwrap();
        fs::write(day_dir.join("rollout-malformed.jsonl"), "{").unwrap();
        write_jsonl(
            &day_dir.join("rollout-good.jsonl"),
            &[
                json!({"type": "session_meta", "payload": {"id": "good", "cwd": "/work/good"}}),
                json!({"type": "event_msg", "payload": {"type": "user_message", "message": "Updated prompt"}}),
            ],
        );

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let mut known = KnownSessions::new();
        known.insert(("codex".to_string(), "malformed".to_string()), 0.0);
        known.insert(("codex".to_string(), "good".to_string()), 0.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert_eq!(scan.new_or_modified.len(), 1);
        assert_eq!(scan.new_or_modified[0].id, "good");
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn incremental_deletes_valid_changed_file_that_no_longer_qualifies() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::create_dir_all(sessions_dir.join("2026/06/21")).unwrap();
        let session_file = sessions_dir.join("2026/06/21/rollout-parse-gone.jsonl");
        fs::write(
            &session_file,
            json!({"type": "session_meta", "payload": {"id": "parse-gone"}}).to_string(),
        )
        .unwrap();

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let mut known = KnownSessions::new();
        known.insert(("codex".to_string(), "parse-gone".to_string()), 0.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert!(scan.new_or_modified.is_empty());
        assert_eq!(scan.deleted_ids, vec!["parse-gone"]);

        let mut emitted = Vec::new();
        let mut on_session = |session| emitted.push(session);
        let streaming_scan = adapter.find_sessions_incremental_streaming(&known, &mut on_session);
        assert!(emitted.is_empty());
        assert!(streaming_scan.new_or_modified.is_empty());
        assert_eq!(streaming_scan.deleted_ids, vec!["parse-gone"]);
    }

    #[test]
    fn incremental_scan_errors_do_not_delete_known_sessions() {
        let temp = tempdir().unwrap();
        let sessions_dir = temp.path().join("sessions");
        fs::write(&sessions_dir, "not a directory").unwrap();

        let adapter = CodexAdapter::new(sessions_dir, temp.path().join("session_index.jsonl"));
        let mut known = KnownSessions::new();
        known.insert(("codex".to_string(), "abc123".to_string()), 1.0);

        let scan = adapter.find_sessions_incremental(&known);
        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());

        let mut emitted = Vec::new();
        let mut on_session = |session| emitted.push(session);
        let streaming_scan = adapter.find_sessions_incremental_streaming(&known, &mut on_session);
        assert!(emitted.is_empty());
        assert!(streaming_scan.new_or_modified.is_empty());
        assert!(streaming_scan.deleted_ids.is_empty());
    }
}
