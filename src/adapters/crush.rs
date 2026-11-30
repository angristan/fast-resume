use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Local;
use rusqlite::Connection;
use serde_json::Value;

use crate::config;
use crate::model::{RawAdapterStats, Session, truncate_title};

use super::shared::{
    build_resume_command, deleted_ids_for_agent, failed_incremental_scan, session_needs_update,
    string_at, timestamp_from_ms, timestamp_from_seconds,
};
use super::{Adapter, IncrementalScan, KnownSessions, SessionCallback};

#[derive(Debug, Clone)]
pub struct CrushAdapter {
    projects_file: PathBuf,
}

impl Default for CrushAdapter {
    fn default() -> Self {
        Self {
            projects_file: config::crush_projects_file(),
        }
    }
}

impl Adapter for CrushAdapter {
    fn name(&self) -> &'static str {
        "crush"
    }

    fn supports_yolo(&self) -> bool {
        true
    }

    fn find_sessions(&self) -> Vec<Session> {
        let projects = crush_projects(&self.projects_file);
        projects
            .into_iter()
            .flat_map(|(project_path, db_path)| load_crush_db(self.name(), &db_path, &project_path))
            .collect()
    }

    fn find_sessions_incremental(&self, known: &KnownSessions) -> IncrementalScan {
        self.find_sessions_incremental_with(known, |_| {})
    }

    fn find_sessions_incremental_streaming(
        &self,
        known: &KnownSessions,
        on_session: &mut SessionCallback<'_>,
    ) -> IncrementalScan {
        self.find_sessions_incremental_with(known, on_session)
    }

    fn resume_command(&self, session: &Session, yolo: bool) -> Vec<String> {
        build_resume_command("crush", &["--yolo"], yolo, &["--session"], &session.id)
    }

    fn raw_stats(&self) -> RawAdapterStats {
        let projects = crush_projects(&self.projects_file);
        RawAdapterStats {
            agent: self.name(),
            data_dir: self
                .projects_file
                .parent()
                .unwrap_or(Path::new(""))
                .display()
                .to_string(),
            available: self.projects_file.exists(),
            file_count: projects.len(),
            total_bytes: projects
                .iter()
                .filter_map(|(_, path)| path.metadata().ok().map(|m| m.len()))
                .sum(),
        }
    }
}

impl CrushAdapter {
    fn find_sessions_incremental_with<F>(
        &self,
        known: &KnownSessions,
        mut on_session: F,
    ) -> IncrementalScan
    where
        F: FnMut(Session),
    {
        let Some((projects, complete)) = crush_projects_checked(&self.projects_file) else {
            return failed_incremental_scan(self.name());
        };
        let mut current_ids = HashSet::new();
        let mut new_or_modified = Vec::new();

        for (project_path, db_path) in projects {
            let Some(load) = load_crush_db_checked(self.name(), &db_path, &project_path) else {
                return failed_incremental_scan(self.name());
            };
            current_ids.extend(load.incomplete_ids);
            for session in load.sessions {
                current_ids.insert(session.id.clone());
                if session_needs_update(known, self.name(), &session.id, session.mtime) {
                    on_session(session.clone());
                    new_or_modified.push(session);
                }
            }
        }

        IncrementalScan {
            agent: self.name(),
            new_or_modified,
            deleted_ids: if complete {
                deleted_ids_for_agent(known, self.name(), &current_ids)
            } else {
                Vec::new()
            },
        }
    }
}

fn load_crush_db(agent: &'static str, db_path: &Path, project_path: &str) -> Vec<Session> {
    load_crush_db_checked(agent, db_path, project_path)
        .map(|load| load.sessions)
        .unwrap_or_default()
}

#[derive(Default)]
struct CrushLoad {
    sessions: Vec<Session>,
    incomplete_ids: HashSet<String>,
}

fn load_crush_db_checked(
    agent: &'static str,
    db_path: &Path,
    project_path: &str,
) -> Option<CrushLoad> {
    let conn = Connection::open(db_path).ok()?;
    // Subagents run in child sessions, which Crush's own session list leaves out.
    let mut stmt = conn
        .prepare(
            r#"
        SELECT
            s.id, s.title, s.message_count, s.updated_at, s.created_at,
            m.role, m.parts, m.created_at as msg_created_at,
            m.updated_at as msg_updated_at
        FROM sessions s
        LEFT JOIN messages m ON m.session_id = s.id
        WHERE s.message_count > 0 AND s.parent_session_id IS NULL
        ORDER BY s.updated_at DESC, m.created_at ASC
        "#,
        )
        .ok()?;

    let mut data: HashMap<String, (String, i64, i64, Option<f64>)> = HashMap::new();
    let mut messages: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                row.get::<_, Option<i64>>(3)?.unwrap_or_default(),
                row.get::<_, Option<i64>>(4)?.unwrap_or_default(),
                row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                row.get::<_, Option<i64>>(7)?.unwrap_or_default(),
                row.get::<_, Option<i64>>(8)?.unwrap_or_default(),
            ))
        })
        .ok()?;

    for row in rows {
        let (id, title, updated_at, created_at, role, parts, msg_created_at, msg_updated_at) =
            row.ok()?;
        let activity_at =
            crush_activity_seconds([updated_at, created_at, msg_created_at, msg_updated_at]);
        data.entry(id.clone())
            .and_modify(|(_, _, _, known_activity_at)| {
                if activity_at.is_some_and(|activity_at| {
                    known_activity_at.is_none_or(|known| activity_at > known)
                }) {
                    *known_activity_at = activity_at;
                }
            })
            .or_insert((title, updated_at, created_at, activity_at));
        if !role.is_empty() {
            messages.entry(id).or_default().push((role, parts));
        }
    }

    let mut sessions = Vec::new();
    let mut incomplete_ids = HashSet::new();
    for (id, (title, updated_at, created_at, activity_at)) in data {
        let mut rendered = Vec::new();
        let mut first_user = String::new();
        let timestamp = crush_timestamp(updated_at)
            .or_else(|| crush_timestamp(created_at))
            .unwrap_or_else(Local::now);
        let session_messages = messages.remove(&id).unwrap_or_default();
        for (role, parts) in session_messages {
            let Some(text) = crush_parts_text(&parts) else {
                incomplete_ids.insert(id.clone());
                continue;
            };
            if text.is_empty() {
                continue;
            }
            if role == "user" && first_user.is_empty() {
                first_user = text.clone();
            }
            let prefix = if role == "user" { "» " } else { "  " };
            rendered.push(format!("{prefix}{text}"));
        }
        if incomplete_ids.contains(&id) {
            continue;
        }
        if rendered.is_empty() || first_user.is_empty() {
            continue;
        }
        let final_title = if title.is_empty() {
            truncate_title(&first_user, 100, true)
        } else {
            title
        };
        let mut session = Session::new(
            id,
            agent,
            final_title,
            project_path,
            timestamp,
            rendered.join("\n\n"),
            rendered.len(),
        );
        session.mtime = crush_refresh_marker(
            activity_at.unwrap_or_else(|| session.timestamp.timestamp() as f64),
            &session,
        );
        sessions.push(session);
    }
    Some(CrushLoad {
        sessions,
        incomplete_ids,
    })
}

fn crush_activity_seconds(values: impl IntoIterator<Item = i64>) -> Option<f64> {
    values
        .into_iter()
        .filter_map(crush_timestamp_seconds)
        .reduce(f64::max)
}

fn crush_refresh_marker(activity_at: f64, session: &Session) -> f64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    const FINGERPRINT_BITS: u32 = 20;
    const FINGERPRINT_MASK: u64 = (1 << FINGERPRINT_BITS) - 1;
    const MARKER_TAG: u64 = 1 << 52;

    let mut hash = FNV_OFFSET;
    let mut update = |bytes: &[u8]| {
        for byte in (bytes.len() as u64)
            .to_le_bytes()
            .into_iter()
            .chain(bytes.iter().copied())
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    };
    update(session.id.as_bytes());
    update(session.agent.as_bytes());
    update(session.title.as_bytes());
    update(session.directory.as_bytes());
    update(&session.timestamp.timestamp().to_le_bytes());
    update(&session.timestamp.timestamp_subsec_nanos().to_le_bytes());
    update(session.content.as_bytes());
    update(&(session.message_count as u64).to_le_bytes());
    update(&[u8::from(session.yolo)]);

    let seconds = activity_at.floor().clamp(0.0, f64::from(u32::MAX)) as u64;
    (MARKER_TAG | (seconds << FINGERPRINT_BITS) | (hash & FINGERPRINT_MASK)) as f64
}

fn crush_timestamp_seconds(value: i64) -> Option<f64> {
    if value <= 0 {
        None
    } else if value > 100_000_000_000 {
        Some(value as f64 / 1000.0)
    } else {
        Some(value as f64)
    }
}

fn crush_timestamp(value: i64) -> Option<chrono::DateTime<Local>> {
    if value <= 0 {
        None
    } else if value > 100_000_000_000 {
        timestamp_from_ms(Some(value))
    } else {
        timestamp_from_seconds(Some(value))
    }
}

fn crush_projects(projects_file: &Path) -> Vec<(String, PathBuf)> {
    crush_projects_checked(projects_file)
        .map(|(projects, _)| projects)
        .unwrap_or_default()
}

/// Returns the projects whose database exists, plus a completeness flag that
/// is false when a project's database could not be checked.
fn crush_projects_checked(projects_file: &Path) -> Option<(Vec<(String, PathBuf)>, bool)> {
    if !projects_file.try_exists().ok()? {
        return Some((Vec::new(), true));
    }
    let data = serde_json::from_slice::<Value>(&fs::read(projects_file).ok()?).ok()?;
    let mut projects = Vec::new();
    let mut complete = true;
    if let Some(items) = data.get("projects").and_then(Value::as_array) {
        for project in items {
            let project_path = string_at(project, &["path"]);
            let data_dir = string_at(project, &["data_dir"]);
            if !data_dir.is_empty() {
                let db = PathBuf::from(data_dir).join("crush.db");
                match db.try_exists() {
                    Ok(true) => projects.push((project_path, db)),
                    Ok(false) => {}
                    Err(_) => complete = false,
                }
            }
        }
    }
    Some((projects, complete))
}

fn crush_parts_text(parts_json: &str) -> Option<String> {
    let parts = serde_json::from_str::<Value>(parts_json).ok()?;
    let parts = parts.as_array()?;
    let mut out = Vec::new();
    for part in parts {
        let part_type = string_at(part, &["type"]);
        match part_type.as_str() {
            "text" => {
                let text = string_at(part, &["data", "text"]);
                if !text.is_empty() {
                    out.push(text);
                }
            }
            "tool_result" => {
                let content = string_at(part, &["data", "content"]);
                if !content.is_empty() && content.chars().count() < 500 {
                    let name = string_at(part, &["data", "name"]);
                    let name = if name.is_empty() { "tool" } else { &name };
                    let short: String = content.chars().take(200).collect();
                    out.push(format!("[{name}]: {short}"));
                }
            }
            "tool_call" => {
                let name = string_at(part, &["data", "name"]);
                if !name.is_empty() {
                    out.push(format!("[calling {name}]"));
                }
            }
            _ => {}
        }
    }
    Some(out.join(" "))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use chrono::Local;
    use rusqlite::Connection;
    use serde_json::json;
    use tempfile::tempdir;

    use crate::adapters::{Adapter, KnownSessions};

    use super::*;

    #[test]
    fn resume_command_supports_yolo() {
        let adapter = CrushAdapter {
            projects_file: PathBuf::from("projects.json"),
        };
        let session = Session::new(
            "crush-1",
            "crush",
            "Title",
            "/work/crush",
            Local::now(),
            "",
            0,
        );

        assert_eq!(
            adapter.resume_command(&session, true),
            vec!["crush", "--yolo", "--session", "crush-1"]
        );
    }

    #[test]
    fn renders_crush_parts_text() {
        let text = crush_parts_text(
            &json!([
                {"type": "text", "data": {"text": "hello"}},
                {"type": "tool_call", "data": {"name": "edit"}},
                {"type": "tool_result", "data": {"name": "edit", "content": "ok"}}
            ])
            .to_string(),
        )
        .unwrap();

        assert!(text.contains("hello"));
        assert!(text.contains("[calling edit]"));
        assert!(text.contains("[edit]: ok"));
    }

    #[test]
    fn indexes_session_with_short_user_prompt() {
        let temp = tempdir().unwrap();
        let projects_file = temp.path().join("projects.json");
        let data_dir = temp.path().join("project-data");
        fs::create_dir(&data_dir).unwrap();
        let db_path = data_dir.join("crush.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                parent_session_id TEXT,
                title TEXT,
                message_count INTEGER,
                updated_at INTEGER,
                created_at INTEGER
            );
            CREATE TABLE messages (
                session_id TEXT,
                role TEXT,
                parts TEXT,
                created_at INTEGER,
                updated_at INTEGER
            );
            "#,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, message_count, updated_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("crush-short", "", 1_i64, 1_720_000_000_i64, 1_720_000_000_i64),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (session_id, role, parts, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                "crush-short",
                "user",
                json!([{"type": "text", "data": {"text": "Hi"}}]).to_string(),
                1_720_000_000_i64,
                1_720_000_000_i64,
            ),
        )
        .unwrap();
        fs::write(
            &projects_file,
            json!({
                "projects": [{
                    "path": "/work/crush",
                    "data_dir": data_dir
                }]
            })
            .to_string(),
        )
        .unwrap();

        let sessions = CrushAdapter { projects_file }.find_sessions();

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "crush-short");
        assert_eq!(sessions[0].title, "Hi");
        assert_eq!(sessions[0].content, "» Hi");
    }

    #[test]
    fn skips_child_sessions_and_deletes_indexed_ones() {
        let temp = tempdir().unwrap();
        let projects_file = temp.path().join("projects.json");
        let data_dir = temp.path().join("project-data");
        fs::create_dir(&data_dir).unwrap();
        let conn = Connection::open(data_dir.join("crush.db")).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                parent_session_id TEXT,
                title TEXT,
                message_count INTEGER,
                updated_at INTEGER,
                created_at INTEGER
            );
            CREATE TABLE messages (
                session_id TEXT,
                role TEXT,
                parts TEXT,
                created_at INTEGER,
                updated_at INTEGER
            );
            INSERT INTO sessions VALUES
                ('crush-1', NULL, 'Fix the bug', 1, 1720000000, 1720000000),
                ('msg-1$$call-1', 'crush-1', 'New Agent Session', 1, 1720000000, 1720000000);
            INSERT INTO messages VALUES
                ('crush-1', 'user', '[{"type":"text","data":{"text":"Fix it"}}]', 1720000000, 1720000000),
                ('msg-1$$call-1', 'user', '[{"type":"text","data":{"text":"Find it"}}]', 1720000000, 1720000000);
            "#,
        )
        .unwrap();
        fs::write(
            &projects_file,
            json!({"projects": [{"path": "/work/crush", "data_dir": data_dir}]}).to_string(),
        )
        .unwrap();
        let adapter = CrushAdapter { projects_file };
        // Indexed before subagent sessions were skipped.
        let mut known = KnownSessions::new();
        known.insert(("crush".to_string(), "msg-1$$call-1".to_string()), 1.0);

        let full = adapter.find_sessions();
        let scan = adapter.find_sessions_incremental(&known);

        for sessions in [&full, &scan.new_or_modified] {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id, "crush-1");
        }
        assert_eq!(scan.deleted_ids, ["msg-1$$call-1"]);
    }

    #[test]
    fn distinguishes_malformed_parts_from_valid_empty_parts() {
        assert_eq!(crush_parts_text("{"), None);
        assert_eq!(crush_parts_text("{}"), None);
        assert_eq!(crush_parts_text("[]"), Some(String::new()));
    }

    #[test]
    fn incremental_projects_file_errors_do_not_delete_known_sessions() {
        let temp = tempdir().unwrap();
        let projects_file = temp.path().join("projects.json");
        fs::create_dir(&projects_file).unwrap();
        let adapter = CrushAdapter { projects_file };
        let mut known = KnownSessions::new();
        known.insert(("crush".to_string(), "crush-1".to_string()), 1.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn incremental_db_errors_do_not_delete_known_sessions() {
        let temp = tempdir().unwrap();
        let projects_file = temp.path().join("projects.json");
        let data_dir = temp.path().join("project-data");
        fs::create_dir(&data_dir).unwrap();
        fs::write(data_dir.join("crush.db"), "not sqlite").unwrap();
        fs::write(
            &projects_file,
            json!({
                "projects": [{
                    "path": "/work/crush",
                    "data_dir": data_dir
                }]
            })
            .to_string(),
        )
        .unwrap();
        let adapter = CrushAdapter { projects_file };
        let mut known = KnownSessions::new();
        known.insert(("crush".to_string(), "crush-1".to_string()), 1.0);

        let scan = adapter.find_sessions_incremental(&known);

        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
    }

    #[test]
    fn incremental_detects_message_updates_within_same_second() {
        let temp = tempdir().unwrap();
        let projects_file = temp.path().join("projects.json");
        let data_dir = temp.path().join("project-data");
        fs::create_dir(&data_dir).unwrap();
        let db_path = data_dir.join("crush.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                parent_session_id TEXT,
                title TEXT,
                message_count INTEGER,
                updated_at INTEGER,
                created_at INTEGER
            );
            CREATE TABLE messages (
                session_id TEXT,
                role TEXT,
                parts TEXT,
                created_at INTEGER,
                updated_at INTEGER
            );
            "#,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, message_count, updated_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            ("crush-1", "Crush thread", 1_i64, 1_720_000_000_123_i64, 1_720_000_000_000_i64),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (session_id, role, parts, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                "crush-1",
                "user",
                json!([{"type": "text", "data": {"text": "Original prompt"}}]).to_string(),
                1_720_000_000_123_i64,
                1_720_000_000_123_i64,
            ),
        )
        .unwrap();
        fs::write(
            &projects_file,
            json!({
                "projects": [{
                    "path": "/work/crush",
                    "data_dir": data_dir
                }]
            })
            .to_string(),
        )
        .unwrap();
        let adapter = CrushAdapter { projects_file };
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        let mut known = KnownSessions::new();
        known.insert(
            ("crush".to_string(), "crush-1".to_string()),
            sessions[0].mtime,
        );

        conn.execute(
            "UPDATE messages SET parts = ?1, updated_at = ?2 WHERE session_id = ?3",
            (
                json!([{"type": "text", "data": {"text": "Updated prompt"}}]).to_string(),
                1_720_000_000_999_i64,
                "crush-1",
            ),
        )
        .unwrap();

        let scan = adapter.find_sessions_incremental(&known);

        assert_eq!(scan.new_or_modified.len(), 1);
        assert!(scan.new_or_modified[0].content.contains("Updated prompt"));
        assert_ne!(scan.new_or_modified[0].mtime, sessions[0].mtime);
    }

    #[test]
    fn incremental_retains_malformed_parts_and_refreshes_after_repair() {
        let temp = tempdir().unwrap();
        let projects_file = temp.path().join("projects.json");
        let data_dir = temp.path().join("project-data");
        fs::create_dir(&data_dir).unwrap();
        let db_path = data_dir.join("crush.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                parent_session_id TEXT,
                title TEXT,
                message_count INTEGER,
                updated_at INTEGER,
                created_at INTEGER
            );
            CREATE TABLE messages (
                session_id TEXT,
                role TEXT,
                parts TEXT,
                created_at INTEGER,
                updated_at INTEGER
            );
            "#,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, message_count, updated_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                "crush-1",
                "Crush thread",
                1_i64,
                1_720_000_000_i64,
                1_720_000_000_i64,
            ),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (session_id, role, parts, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                "crush-1",
                "user",
                json!([{"type": "text", "data": {"text": "Original prompt"}}]).to_string(),
                1_720_000_000_i64,
                1_720_000_000_i64,
            ),
        )
        .unwrap();
        fs::write(
            &projects_file,
            json!({
                "projects": [{
                    "path": "/work/crush",
                    "data_dir": data_dir
                }]
            })
            .to_string(),
        )
        .unwrap();
        let adapter = CrushAdapter { projects_file };
        let session = adapter.find_sessions().pop().unwrap();
        let mut known = KnownSessions::new();
        known.insert(("crush".to_string(), "crush-1".to_string()), session.mtime);

        conn.execute(
            "UPDATE messages SET parts = ?1, updated_at = ?2 WHERE session_id = ?3",
            ("{", 1_720_000_000_i64, "crush-1"),
        )
        .unwrap();
        let malformed_scan = adapter.find_sessions_incremental(&known);

        assert!(malformed_scan.new_or_modified.is_empty());
        assert!(malformed_scan.deleted_ids.is_empty());
        assert!(adapter.find_sessions().is_empty());

        conn.execute(
            "UPDATE messages SET parts = ?1, updated_at = ?2 WHERE session_id = ?3",
            (
                json!([{"type": "text", "data": {"text": "Repaired prompt"}}]).to_string(),
                1_720_000_000_i64,
                "crush-1",
            ),
        )
        .unwrap();
        let repaired_scan = adapter.find_sessions_incremental(&known);

        assert_eq!(repaired_scan.new_or_modified.len(), 1);
        assert!(
            repaired_scan.new_or_modified[0]
                .content
                .contains("Repaired prompt")
        );
        assert!(repaired_scan.deleted_ids.is_empty());
        assert_ne!(repaired_scan.new_or_modified[0].mtime, session.mtime);

        let mut refreshed_known = KnownSessions::new();
        refreshed_known.insert(
            ("crush".to_string(), "crush-1".to_string()),
            repaired_scan.new_or_modified[0].mtime,
        );
        let unchanged_scan = adapter.find_sessions_incremental(&refreshed_known);

        assert!(unchanged_scan.new_or_modified.is_empty());
        assert!(unchanged_scan.deleted_ids.is_empty());
    }

    fn write_crush_project(project_dir: &Path, session_id: &str, prompt: &str) -> PathBuf {
        let data_dir = project_dir.join(".crush");
        fs::create_dir_all(&data_dir).unwrap();
        let conn = Connection::open(data_dir.join("crush.db")).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                parent_session_id TEXT,
                title TEXT,
                message_count INTEGER,
                updated_at INTEGER,
                created_at INTEGER
            );
            CREATE TABLE IF NOT EXISTS messages (
                session_id TEXT,
                role TEXT,
                parts TEXT,
                created_at INTEGER,
                updated_at INTEGER
            );
            "#,
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, message_count, updated_at, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            (session_id, "", 1_i64, 1_720_000_000_i64, 1_720_000_000_i64),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (session_id, role, parts, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            (
                session_id,
                "user",
                json!([{"type": "text", "data": {"text": prompt}}]).to_string(),
                1_720_000_000_i64,
                1_720_000_000_i64,
            ),
        )
        .unwrap();
        data_dir
    }

    #[cfg(unix)]
    struct LockedDir(PathBuf);

    #[cfg(unix)]
    impl LockedDir {
        /// Returns None when permissions are not enforced, for example as root.
        fn lock(path: &Path) -> Option<Self> {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
            let locked = Self(path.to_path_buf());
            fs::read_dir(path).is_err().then_some(locked)
        }
    }

    #[cfg(unix)]
    impl Drop for LockedDir {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
        }
    }

    #[cfg(unix)]
    #[test]
    fn incremental_unreadable_project_keeps_known_sessions() {
        let temp = tempdir().unwrap();
        let projects_file = temp.path().join("crush/projects.json");
        fs::create_dir_all(projects_file.parent().unwrap()).unwrap();
        let locked_project = temp.path().join("locked");
        let open_project = temp.path().join("open");
        let locked_data_dir = write_crush_project(&locked_project, "crush-locked", "Locked prompt");
        let open_data_dir = write_crush_project(&open_project, "crush-open", "Open prompt");
        fs::write(
            &projects_file,
            json!({
                "projects": [
                    {"path": locked_project, "data_dir": locked_data_dir},
                    {"path": open_project, "data_dir": open_data_dir}
                ]
            })
            .to_string(),
        )
        .unwrap();
        let adapter = CrushAdapter { projects_file };
        let mut known = KnownSessions::new();
        for session in adapter.find_sessions() {
            known.insert(("crush".to_string(), session.id), session.mtime);
        }
        assert_eq!(known.len(), 2);
        known.insert(("crush".to_string(), "crush-gone".to_string()), 1.0);
        write_crush_project(&open_project, "crush-new", "New prompt");
        let Some(lock) = LockedDir::lock(&locked_data_dir) else {
            return;
        };

        let locked_scan = adapter.find_sessions_incremental(&known);

        drop(lock);
        assert_eq!(locked_scan.new_or_modified.len(), 1);
        assert_eq!(locked_scan.new_or_modified[0].id, "crush-new");
        assert!(locked_scan.deleted_ids.is_empty());

        let recovered_scan = adapter.find_sessions_incremental(&known);

        assert_eq!(recovered_scan.new_or_modified.len(), 1);
        assert_eq!(recovered_scan.deleted_ids, ["crush-gone"]);
    }

    #[cfg(unix)]
    #[test]
    fn incremental_unreadable_projects_dir_keeps_known_sessions() {
        let temp = tempdir().unwrap();
        let crush_dir = temp.path().join("crush");
        let projects_file = crush_dir.join("projects.json");
        fs::create_dir_all(&crush_dir).unwrap();
        let project = temp.path().join("project");
        let data_dir = write_crush_project(&project, "crush-1", "Prompt");
        fs::write(
            &projects_file,
            json!({"projects": [{"path": project, "data_dir": data_dir}]}).to_string(),
        )
        .unwrap();
        let adapter = CrushAdapter { projects_file };
        let mut known = KnownSessions::new();
        known.insert(("crush".to_string(), "crush-1".to_string()), 1.0);
        let Some(lock) = LockedDir::lock(&crush_dir) else {
            return;
        };

        let scan = adapter.find_sessions_incremental(&known);

        drop(lock);
        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());
    }
}
