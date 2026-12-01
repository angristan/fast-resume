//! Hermes Agent stores sessions and messages in a WAL-mode SQLite database at
//! `$HERMES_HOME/state.db` (defaulting to `~/.hermes/state.db`).
//!
//! Human sessions (`cli`, `local`, and gateway platforms such as `matrix`),
//! including resumable `archived` rows, are indexed; subagent, automated
//! (`cron`, `webhook`, `push`, `kanban`, `tool`, `oneshot`), and `hidden`
//! sessions are skipped. Compression lineages are projected onto their live
//! tip, and `directory` prefers `cwd` over `git_repo_root` for `exec()` handoff.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Local, TimeZone};
use rusqlite::{Connection, OpenFlags, params_from_iter};
use serde_json::Value;

use crate::config;
use crate::model::{RawAdapterStats, Session, file_timestamp, truncate_title};

use super::shared::{
    build_resume_command, deleted_ids_for_agent, failed_incremental_scan, session_needs_update,
    sqlite_file_stats, sqlite_mtime,
};
use super::{Adapter, IncrementalScan, KnownSessions, SessionCallback};

/// Mirrors Hermes's automated/non-interactive source set (`_AUTOMATED_SOURCES`
/// plus `subagent`).
const EXCLUDED_SOURCES: &[&str] = &[
    "subagent", "cron", "webhook", "push", "kanban", "tool", "oneshot",
];

const STEER_OPEN_PREFIX: &str = "[OUT-OF-BAND USER MESSAGE";
const STEER_CLOSE_MARKER: &str = "[/OUT-OF-BAND USER MESSAGE]";

/// Control-frame prefixes Hermes injects as `role = 'user'` rows without a
/// `display_kind`.
const INTERNAL_USER_PREFIXES: &[&str] = &[
    "[IMPORTANT:",
    "[SYSTEM:",
    "[System:",
    "[CONTEXT",
    "[PRIOR CONTEXT",
    "[ASYNC DELEGATION",
];

const MAX_LINEAGE_DEPTH: usize = 100;

#[derive(Debug, Clone)]
pub struct HermesAdapter {
    data_dir: PathBuf,
    db_path: PathBuf,
}

impl Default for HermesAdapter {
    fn default() -> Self {
        Self {
            data_dir: config::hermes_dir(),
            db_path: config::hermes_db(),
        }
    }
}

impl HermesAdapter {
    #[allow(dead_code)]
    pub fn new(data_dir: PathBuf) -> Self {
        let db_path = data_dir.join("state.db");
        Self { data_dir, db_path }
    }

    fn incremental(
        &self,
        known: &KnownSessions,
        on_session: Option<&mut SessionCallback<'_>>,
    ) -> IncrementalScan {
        match self.db_path.try_exists() {
            Ok(true) => load_hermes_db_incremental(self.name(), &self.db_path, known, on_session),
            Ok(false) => IncrementalScan {
                agent: self.name(),
                new_or_modified: Vec::new(),
                deleted_ids: deleted_ids_for_agent(known, self.name(), &HashSet::new()),
            },
            Err(_) => failed_incremental_scan(self.name()),
        }
    }
}

impl Adapter for HermesAdapter {
    fn name(&self) -> &'static str {
        "hermes"
    }

    fn supports_yolo(&self) -> bool {
        true
    }

    fn find_sessions(&self) -> Vec<Session> {
        // Like other SQLite adapters, full scans degrade to empty on transient
        // open/read errors while incremental scans fail closed via
        // `failed_incremental_scan` so indexed sessions are never deleted.
        match self.db_path.try_exists() {
            Ok(true) => load_hermes_db(self.name(), &self.db_path),
            Ok(false) | Err(_) => Vec::new(),
        }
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
        build_resume_command("hermes", &["--yolo"], yolo, &["--resume"], &session.id)
    }

    fn raw_stats(&self) -> RawAdapterStats {
        if !self.db_path.exists() {
            return RawAdapterStats {
                agent: self.name(),
                data_dir: self.data_dir.display().to_string(),
                available: false,
                file_count: 0,
                total_bytes: 0,
            };
        }
        let (file_count, total_bytes) = sqlite_file_stats(&self.db_path);
        RawAdapterStats {
            agent: self.name(),
            data_dir: format!("{} (sqlite)", self.data_dir.display()),
            available: true,
            file_count,
            total_bytes,
        }
    }
}

/// Optional columns discovered on `sessions` and `messages` so older Hermes
/// databases remain readable alongside newer schemas.
struct HermesSchema {
    session_cols: HashSet<String>,
    message_cols: HashSet<String>,
}

impl HermesSchema {
    fn detect(conn: &Connection) -> Option<Self> {
        let session_cols = table_columns(conn, "sessions")?;
        let message_cols = table_columns(conn, "messages")?;
        if !session_cols.contains("id")
            || !session_cols.contains("source")
            || !message_cols.contains("id")
            || !message_cols.contains("session_id")
            || !message_cols.contains("role")
            || !message_cols.contains("content")
        {
            return None;
        }
        Some(Self {
            session_cols,
            message_cols,
        })
    }

    fn active_clause(&self) -> &'static str {
        match (
            self.message_cols.contains("active"),
            self.message_cols.contains("compacted"),
        ) {
            (true, true) => " AND (COALESCE(active, 1) = 1 OR COALESCE(compacted, 0) = 1)",
            (true, false) => " AND COALESCE(active, 1) = 1",
            (false, _) => "",
        }
    }
}

fn optional_col<'a>(cols: &HashSet<String>, name: &'a str, fallback: &'a str) -> &'a str {
    if cols.contains(name) { name } else { fallback }
}

/// One row from `sessions`, reduced to the metadata the adapter indexes.
struct SessionRow {
    id: String,
    source: String,
    parent_session_id: Option<String>,
    end_reason: String,
    title: String,
    display_name: String,
    cwd: String,
    git_repo_root: String,
    started_at: Option<f64>,
    ended_at: Option<f64>,
    last_activity_at: Option<f64>,
    is_branch_or_reset: bool,
    transcript_revision: i64,
    runtime_revision: i64,
}

/// Per-session message counters used for change detection without reading
/// message bodies.
#[derive(Debug, Default, Clone, Copy)]
struct MessageActivity {
    max_id: i64,
    count: i64,
}

impl MessageActivity {
    fn merge(&mut self, other: Self) {
        self.max_id = self.max_id.max(other.max_id);
        self.count += other.count;
    }
}

/// One surfaced conversation tip together with its compression-lineage ids
/// (ordered root -> tip) and inherited title fallback.
struct ResolvedSession {
    tip: SessionRow,
    lineage_ids: Vec<String>,
    inherited_title: String,
}

impl SessionRow {
    fn directory(&self) -> String {
        for candidate in [&self.cwd, &self.git_repo_root] {
            let trimmed = candidate.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        String::new()
    }

    fn metadata_activity_seconds(&self) -> Option<f64> {
        [self.last_activity_at, self.ended_at, self.started_at]
            .into_iter()
            .flatten()
            .filter(|value| value.is_finite() && *value > 0.0)
            .reduce(f64::max)
    }
}

impl ResolvedSession {
    fn combined_activity(
        &self,
        activity_by_session: &HashMap<String, MessageActivity>,
    ) -> MessageActivity {
        let mut combined = MessageActivity::default();
        for id in &self.lineage_ids {
            if let Some(&stats) = activity_by_session.get(id) {
                combined.merge(stats);
            }
        }
        combined
    }

    // Full and incremental scans must agree on this value, or the next launch
    // re-parses every session that a rebuild just indexed.
    fn refresh_marker(&self, activity: MessageActivity, db_path: &Path) -> f64 {
        let activity_at = self
            .tip
            .metadata_activity_seconds()
            .unwrap_or_else(|| sqlite_mtime(db_path));
        hermes_refresh_marker(activity_at, self, activity)
    }
}

/// One user or assistant row loaded from `messages`.
struct MessageRecord {
    role: String,
    content: String,
    timestamp: Option<f64>,
    display_kind: Option<String>,
    message_uid: Option<String>,
}

fn open_hermes_db(db_path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let _ = conn.busy_timeout(Duration::from_millis(500));
    Ok(conn)
}

fn load_hermes_db(agent: &'static str, db_path: &Path) -> Vec<Session> {
    let Ok(conn) = open_hermes_db(db_path) else {
        return Vec::new();
    };
    let Some(schema) = HermesSchema::detect(&conn) else {
        return Vec::new();
    };
    let Some(rows) = load_session_rows(&conn, &schema, false) else {
        return Vec::new();
    };
    let Some(activity_by_session) = load_message_activity(&conn, &schema, false) else {
        return Vec::new();
    };
    let Some(mut messages_by_session) = load_messages(&conn, &schema, None, false) else {
        return Vec::new();
    };

    let resolved = resolve_compression_lineages(rows);
    let mut sessions = Vec::new();
    for entry in resolved {
        let activity = entry.combined_activity(&activity_by_session);
        if activity.count == 0 {
            continue;
        }
        let records = take_lineage_messages(&entry.lineage_ids, &mut messages_by_session);
        if records.is_empty() {
            continue;
        }
        let mtime = entry.refresh_marker(activity, db_path);
        if let Some(session) = build_session(agent, &entry, records, mtime, db_path) {
            sessions.push(session);
        }
    }
    sessions
}

fn load_hermes_db_incremental(
    agent: &'static str,
    db_path: &Path,
    known: &KnownSessions,
    mut on_session: Option<&mut SessionCallback<'_>>,
) -> IncrementalScan {
    let Ok(conn) = open_hermes_db(db_path) else {
        return failed_incremental_scan(agent);
    };
    let Some(schema) = HermesSchema::detect(&conn) else {
        return failed_incremental_scan(agent);
    };
    let Some(rows) = load_session_rows(&conn, &schema, true) else {
        return failed_incremental_scan(agent);
    };
    let Some(activity_by_session) = load_message_activity(&conn, &schema, true) else {
        return failed_incremental_scan(agent);
    };

    let resolved = resolve_compression_lineages(rows);
    let mut current_ids = HashSet::new();
    let mut sessions_to_fetch = Vec::new();
    for entry in resolved {
        let activity = entry.combined_activity(&activity_by_session);
        if activity.count == 0 {
            continue;
        }
        let mtime = entry.refresh_marker(activity, db_path);
        current_ids.insert(entry.tip.id.clone());
        if session_needs_update(known, agent, &entry.tip.id, mtime) {
            sessions_to_fetch.push((entry, mtime));
        }
    }

    let mut fetch_ids = Vec::new();
    let mut seen_fetch = HashSet::new();
    for (entry, _) in &sessions_to_fetch {
        for id in &entry.lineage_ids {
            if seen_fetch.insert(id.clone()) {
                fetch_ids.push(id.clone());
            }
        }
    }
    let mut messages_by_session = if fetch_ids.is_empty() {
        HashMap::new()
    } else {
        let Some(loaded) = load_messages(&conn, &schema, Some(&fetch_ids), true) else {
            return failed_incremental_scan(agent);
        };
        loaded
    };

    let mut new_or_modified = Vec::with_capacity(sessions_to_fetch.len());
    for (entry, mtime) in sessions_to_fetch {
        let records = take_lineage_messages(&entry.lineage_ids, &mut messages_by_session);
        if let Some(session) = build_session(agent, &entry, records, mtime, db_path) {
            if let Some(on_session) = on_session.as_mut() {
                on_session(session.clone());
            }
            new_or_modified.push(session);
        } else {
            current_ids.remove(&entry.tip.id);
        }
    }

    IncrementalScan {
        agent,
        new_or_modified,
        deleted_ids: deleted_ids_for_agent(known, agent, &current_ids),
    }
}

/// Collapses compression continuation chains (`parent.end_reason = 'compression'`)
/// onto their live tip so each conversation appears once under its resumable id
/// while retaining ancestor messages and titles.
fn resolve_compression_lineages(rows: Vec<SessionRow>) -> Vec<ResolvedSession> {
    let mut by_id: HashMap<String, SessionRow> =
        rows.into_iter().map(|row| (row.id.clone(), row)).collect();

    let mut parent_of: HashMap<String, String> = HashMap::new();
    let mut superseded: HashSet<String> = HashSet::new();
    for row in by_id.values() {
        if row.is_branch_or_reset {
            continue;
        }
        let Some(parent_id) = row.parent_session_id.as_deref() else {
            continue;
        };
        if parent_id != row.id
            && by_id
                .get(parent_id)
                .is_some_and(|parent| is_compression_edge(row, parent))
        {
            parent_of.insert(row.id.clone(), parent_id.to_string());
            superseded.insert(parent_id.to_string());
        }
    }

    let tip_ids: Vec<String> = by_id
        .keys()
        .filter(|id| !superseded.contains(*id))
        .cloned()
        .collect();

    let mut resolved = Vec::with_capacity(tip_ids.len());
    for tip_id in tip_ids {
        let mut chain = vec![tip_id.clone()];
        let mut visited = HashSet::from([tip_id.clone()]);
        while chain.len() < MAX_LINEAGE_DEPTH
            && let Some(parent_id) = chain.last().and_then(|id| parent_of.get(id))
            && visited.insert(parent_id.clone())
        {
            chain.push(parent_id.clone());
        }

        let inherited_title = chain
            .iter()
            .find_map(|id| {
                let title = by_id.get(id)?.title.trim();
                (!title.is_empty()).then(|| title.to_string())
            })
            .unwrap_or_default();

        chain.reverse();
        if let Some(tip) = by_id.remove(&tip_id) {
            resolved.push(ResolvedSession {
                tip,
                lineage_ids: chain,
                inherited_title,
            });
        }
    }
    resolved
}

/// Matches Hermes's `_is_compression_edge`: the child must start after the
/// parent ended with `compression`.
fn is_compression_edge(child: &SessionRow, parent: &SessionRow) -> bool {
    parent.end_reason == "compression"
        && matches!(
            (child.started_at, parent.ended_at),
            (Some(started_at), Some(ended_at)) if started_at >= ended_at
        )
}

fn take_lineage_messages(
    lineage_ids: &[String],
    messages_by_session: &mut HashMap<String, Vec<MessageRecord>>,
) -> Vec<MessageRecord> {
    if lineage_ids.len() == 1 {
        return messages_by_session
            .remove(&lineage_ids[0])
            .unwrap_or_default();
    }
    let mut combined = Vec::new();
    for id in lineage_ids {
        if let Some(records) = messages_by_session.remove(id) {
            combined.extend(records);
        }
    }
    combined
}

fn table_columns(conn: &Connection, table: &str) -> Option<HashSet<String>> {
    let query = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&query).ok()?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .ok()?
        .collect::<rusqlite::Result<HashSet<_>>>()
        .ok()?;
    (!rows.is_empty()).then_some(rows)
}

/// Loads non-hidden, non-automated session rows. A full rebuild skips
/// unreadable rows; an incremental scan (`strict`) fails closed instead of
/// reporting missing sessions as deleted.
fn load_session_rows(
    conn: &Connection,
    schema: &HermesSchema,
    strict: bool,
) -> Option<Vec<SessionRow>> {
    let cols = &schema.session_cols;
    let parent_session_id = optional_col(cols, "parent_session_id", "NULL");
    let end_reason = optional_col(cols, "end_reason", "''");
    let title = optional_col(cols, "title", "''");
    let display_name = optional_col(cols, "display_name", "''");
    let cwd = optional_col(cols, "cwd", "''");
    let git_repo_root = optional_col(cols, "git_repo_root", "''");
    let started_at = optional_col(cols, "started_at", "NULL");
    let ended_at = optional_col(cols, "ended_at", "NULL");
    let last_activity_at = optional_col(cols, "last_activity_at", "NULL");
    let model_config = optional_col(cols, "model_config", "NULL");
    let transcript_revision = optional_col(cols, "transcript_revision", "0");
    let runtime_revision = optional_col(cols, "runtime_revision", "0");
    let hidden_clause = if cols.contains("hidden") {
        " WHERE COALESCE(hidden, 0) = 0"
    } else {
        ""
    };

    let query = format!(
        "SELECT id, source, {parent_session_id}, {end_reason}, {title}, {display_name}, \
         {cwd}, {git_repo_root}, {started_at}, {ended_at}, {last_activity_at}, \
         {model_config}, {transcript_revision}, {runtime_revision} \
         FROM sessions{hidden_clause}"
    );
    let mut stmt = conn.prepare(&query).ok()?;
    let rows = stmt
        .query_map([], |row| {
            let model_config = row.get::<_, Option<String>>(11)?;
            let (is_delegate, is_branch_or_reset) =
                parse_model_config_flags(model_config.as_deref());
            Ok((
                is_delegate,
                SessionRow {
                    id: row.get(0)?,
                    source: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    parent_session_id: row
                        .get::<_, Option<String>>(2)?
                        .filter(|value| !value.is_empty()),
                    end_reason: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    title: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    display_name: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    cwd: row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    git_repo_root: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    started_at: row.get::<_, Option<f64>>(8)?,
                    ended_at: row.get::<_, Option<f64>>(9)?,
                    last_activity_at: row.get::<_, Option<f64>>(10)?,
                    is_branch_or_reset,
                    transcript_revision: row.get::<_, Option<i64>>(12)?.unwrap_or_default(),
                    runtime_revision: row.get::<_, Option<i64>>(13)?.unwrap_or_default(),
                },
            ))
        })
        .ok()?;

    let mut sessions = Vec::new();
    for row in rows {
        match row {
            Ok((is_delegate, row)) => {
                if !row.id.is_empty()
                    && !is_delegate
                    && !EXCLUDED_SOURCES.contains(&row.source.as_str())
                {
                    sessions.push(row);
                }
            }
            Err(_) if strict => return None,
            Err(_) => {}
        }
    }
    Some(sessions)
}

/// Fast covering-index summary over `messages` (`idx_messages_display_page` on
/// newer Hermes schemas) so incremental refreshes detect inserted, compacted,
/// or rewound turns without scanning message payloads. A tiny follow-up scan
/// merges any legacy `active IS NULL` rows without defeating the partial index.
fn load_message_activity(
    conn: &Connection,
    schema: &HermesSchema,
    strict: bool,
) -> Option<HashMap<String, MessageActivity>> {
    let has_active = schema.message_cols.contains("active");
    let has_compacted = schema.message_cols.contains("compacted");
    let where_clause = match (has_active, has_compacted) {
        (true, true) => " WHERE active = 1 OR compacted = 1",
        (true, false) => " WHERE active = 1",
        (false, _) => "",
    };
    let mut activity = HashMap::new();
    collect_message_activity(
        conn,
        &format!(
            "SELECT session_id, MAX(id), COUNT(*) FROM messages{where_clause} GROUP BY session_id"
        ),
        strict,
        &mut activity,
    )?;
    if has_active {
        collect_message_activity(
            conn,
            "SELECT session_id, MAX(id), COUNT(*) FROM messages WHERE active IS NULL GROUP BY session_id",
            strict,
            &mut activity,
        )?;
    }
    Some(activity)
}

fn collect_message_activity(
    conn: &Connection,
    query: &str,
    strict: bool,
    activity: &mut HashMap<String, MessageActivity>,
) -> Option<()> {
    let mut stmt = conn.prepare(query).ok()?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                MessageActivity {
                    max_id: row.get::<_, Option<i64>>(1)?.unwrap_or_default(),
                    count: row.get::<_, Option<i64>>(2)?.unwrap_or_default(),
                },
            ))
        })
        .ok()?;

    for row in rows {
        match row {
            Ok((session_id, stats)) if stats.count > 0 => {
                activity
                    .entry(session_id)
                    .and_modify(|existing| existing.merge(stats))
                    .or_insert(stats);
            }
            Ok(_) => {}
            Err(_) if strict => return None,
            Err(_) => {}
        }
    }
    Some(())
}

/// Loads visible user and assistant rows for every session, or only `ids`.
/// Full rebuilds skip unreadable rows while incremental fetches (`strict`)
/// fail closed so good indexed data is never replaced with partial content.
fn load_messages(
    conn: &Connection,
    schema: &HermesSchema,
    ids: Option<&[String]>,
    strict: bool,
) -> Option<HashMap<String, Vec<MessageRecord>>> {
    let cols = &schema.message_cols;
    let timestamp = optional_col(cols, "timestamp", "NULL");
    let display_kind = optional_col(cols, "display_kind", "NULL");
    let message_uid = optional_col(cols, "message_uid", "NULL");
    let active_clause = schema.active_clause();
    let summary_clause = if cols.contains("_compressed_summary") {
        " AND COALESCE(_compressed_summary, 0) = 0"
    } else {
        ""
    };
    let display_kind_clause = if cols.contains("display_kind") {
        " AND (display_kind IS NULL OR display_kind IN ('', 'steer'))"
    } else {
        ""
    };

    let base_query = format!(
        "SELECT session_id, role, content, {timestamp}, {display_kind}, {message_uid} \
         FROM messages \
         WHERE role IN ('user', 'assistant'){active_clause}{summary_clause}{display_kind_clause}"
    );

    let mut messages = HashMap::new();
    match ids {
        None => {
            collect_messages(
                conn,
                &format!("{base_query} ORDER BY session_id, id ASC"),
                [],
                strict,
                &mut messages,
            )?;
        }
        Some(ids) => {
            for chunk in ids.chunks(900) {
                let placeholders = vec!["?"; chunk.len()].join(",");
                collect_messages(
                    conn,
                    &format!(
                        "{base_query} AND session_id IN ({placeholders}) ORDER BY session_id, id ASC"
                    ),
                    params_from_iter(chunk.iter()),
                    strict,
                    &mut messages,
                )?;
            }
        }
    }
    Some(messages)
}

fn collect_messages(
    conn: &Connection,
    query: &str,
    params: impl rusqlite::Params,
    strict: bool,
    messages: &mut HashMap<String, Vec<MessageRecord>>,
) -> Option<()> {
    let mut stmt = conn.prepare(query).ok()?;
    let rows = stmt
        .query_map(params, |row| {
            Ok((
                row.get::<_, String>(0)?,
                MessageRecord {
                    role: row.get::<_, String>(1)?,
                    content: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    timestamp: row.get::<_, Option<f64>>(3)?,
                    display_kind: row.get::<_, Option<String>>(4)?,
                    message_uid: row.get::<_, Option<String>>(5)?,
                },
            ))
        })
        .ok()?;

    for row in rows {
        match row {
            Ok((session_id, record)) => {
                messages.entry(session_id).or_default().push(record);
            }
            Err(_) if strict => return None,
            Err(_) => {}
        }
    }
    Some(())
}

fn build_session(
    agent: &'static str,
    entry: &ResolvedSession,
    records: Vec<MessageRecord>,
    mtime: f64,
    db_path: &Path,
) -> Option<Session> {
    let row = &entry.tip;
    let mut turns: Vec<(bool, String)> = Vec::new();
    let mut uid_positions: HashMap<String, usize> = HashMap::new();
    let mut max_msg_ts: Option<f64> = None;

    for record in records {
        if let Some(ts) = record.timestamp.filter(|ts| ts.is_finite() && *ts > 0.0) {
            max_msg_ts = Some(max_msg_ts.map_or(ts, |current| current.max(ts)));
        }
        let is_user = record.role == "user";
        let Some(text) =
            clean_message_text(is_user, &record.content, record.display_kind.as_deref())
        else {
            continue;
        };

        // Compaction and lineage rotation can retain an archived copy
        // alongside an active row with the same `message_uid`; keep the latest
        // copy in its original slot.
        if let Some(uid) = record.message_uid.filter(|uid| !uid.is_empty()) {
            if let Some(&slot) = uid_positions.get(&uid) {
                turns[slot] = (is_user, text);
                continue;
            }
            uid_positions.insert(uid, turns.len());
        }
        turns.push((is_user, text));
    }

    let first_user = turns
        .iter()
        .find(|(is_user, _)| *is_user)
        .map(|(_, text)| text.clone())?;

    let raw_title = [
        entry.inherited_title.as_str(),
        row.display_name.trim(),
        first_user.as_str(),
    ]
    .into_iter()
    .find(|candidate| !candidate.is_empty())
    .unwrap_or("Untitled session");

    let timestamp_secs = [
        row.last_activity_at,
        max_msg_ts,
        row.ended_at,
        row.started_at,
    ]
    .into_iter()
    .flatten()
    .filter(|value| value.is_finite() && *value > 0.0)
    .reduce(f64::max);
    let timestamp = timestamp_secs
        .and_then(timestamp_from_f64_seconds)
        .unwrap_or_else(|| file_timestamp(db_path));

    let message_count = turns.len();
    let content = turns
        .into_iter()
        .map(|(is_user, text)| format!("{}{}", if is_user { "» " } else { "  " }, text))
        .collect::<Vec<_>>()
        .join("\n\n");

    let mut session = Session::new(
        row.id.clone(),
        agent,
        truncate_title(raw_title, 100, true),
        row.directory(),
        timestamp,
        content,
        message_count,
    );
    session.mtime = mtime;
    Some(session)
}

fn clean_message_text(is_user: bool, raw: &str, display_kind: Option<&str>) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !is_user {
        if trimmed.starts_with("[PRIOR CONTEXT") || trimmed.starts_with("[CONTEXT COMPACTION") {
            return None;
        }
        return Some(trimmed.to_string());
    }

    if display_kind == Some("steer") || trimmed.starts_with(STEER_OPEN_PREFIX) {
        let unwrapped = unwrap_steer_message(trimmed);
        return (!unwrapped.is_empty()).then(|| unwrapped.to_string());
    }

    if INTERNAL_USER_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    {
        return None;
    }

    Some(trimmed.to_string())
}

/// Steering turns are stored wrapped in `[OUT-OF-BAND USER MESSAGE ...]\n...\n[/OUT-OF-BAND USER MESSAGE]`.
fn unwrap_steer_message(text: &str) -> &str {
    let mut body = text.trim();
    if body.starts_with(STEER_OPEN_PREFIX)
        && let Some((_, rest)) = body.split_once("]\n")
    {
        body = rest.trim();
    }
    if let Some(stripped) = body.strip_suffix(STEER_CLOSE_MARKER) {
        body = stripped.trim();
    }
    body
}

fn parse_model_config_flags(raw: Option<&str>) -> (bool, bool) {
    let Some(raw) = raw.map(str::trim).filter(|raw| !raw.is_empty()) else {
        return (false, false);
    };
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return (false, false);
    };
    let has = |key: &str| value.get(key).is_some_and(|v| !v.is_null());
    (
        has("_delegate_from"),
        has("_branched_from") || has("_reset_from"),
    )
}

fn timestamp_from_f64_seconds(seconds: f64) -> Option<DateTime<Local>> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    let whole = seconds.trunc() as i64;
    let nanos = (seconds.fract() * 1_000_000_000.0).round() as u32;
    let (whole, nanos) = if nanos >= 1_000_000_000 {
        (whole.saturating_add(1), nanos - 1_000_000_000)
    } else {
        (whole, nanos)
    };
    Local.timestamp_opt(whole, nanos).single()
}

/// Packs the activity timestamp and a 20-bit fingerprint of session metadata,
/// compression lineage, and message counters into an exact `f64` integer, so
/// renames, directory updates, and same-second message edits trigger
/// incremental re-indexing.
fn hermes_refresh_marker(
    activity_at: f64,
    entry: &ResolvedSession,
    activity: MessageActivity,
) -> f64 {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    const FINGERPRINT_BITS: u32 = 20;
    const FINGERPRINT_MASK: u64 = (1 << FINGERPRINT_BITS) - 1;
    const MARKER_TAG: u64 = 1 << 52;

    let row = &entry.tip;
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
    update(row.id.as_bytes());
    update(row.source.as_bytes());
    update(entry.inherited_title.as_bytes());
    update(row.display_name.as_bytes());
    update(row.cwd.as_bytes());
    update(row.git_repo_root.as_bytes());
    update(&row.transcript_revision.to_le_bytes());
    update(&row.runtime_revision.to_le_bytes());
    for id in &entry.lineage_ids {
        update(id.as_bytes());
    }
    update(&activity.max_id.to_le_bytes());
    update(&activity.count.to_le_bytes());

    let seconds = activity_at.floor().clamp(0.0, f64::from(u32::MAX)) as u64;
    (MARKER_TAG | (seconds << FINGERPRINT_BITS) | (hash & FINGERPRINT_MASK)) as f64
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;

    fn create_hermes_db(db_path: &Path) -> Connection {
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let conn = Connection::open(db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                source TEXT NOT NULL,
                model TEXT,
                model_config TEXT,
                parent_session_id TEXT,
                started_at REAL NOT NULL,
                ended_at REAL,
                end_reason TEXT,
                message_count INTEGER DEFAULT 0,
                title TEXT,
                display_name TEXT,
                cwd TEXT,
                git_repo_root TEXT,
                last_activity_at REAL,
                hidden INTEGER NOT NULL DEFAULT 0,
                archived INTEGER NOT NULL DEFAULT 0,
                transcript_revision INTEGER NOT NULL DEFAULT 0,
                runtime_revision INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id),
                role TEXT NOT NULL,
                content TEXT,
                tool_name TEXT,
                timestamp REAL NOT NULL,
                active INTEGER NOT NULL DEFAULT 1,
                compacted INTEGER NOT NULL DEFAULT 0,
                display_kind TEXT,
                _compressed_summary INTEGER NOT NULL DEFAULT 0,
                message_uid TEXT
            );
            "#,
        )
        .unwrap();
        conn
    }

    #[test]
    fn parses_hermes_sessions_filters_noise_and_unwraps_steer() {
        let temp = tempdir().unwrap();
        let db_path = temp.path().join("state.db");
        let conn = create_hermes_db(&db_path);

        conn.execute_batch(
            r#"
            INSERT INTO sessions (id, source, started_at, last_activity_at, title, cwd, git_repo_root, archived)
            VALUES
                ('hermes-archived', 'cli', 1784109660.0, NULL, NULL, '', '/work/fallback-repo', 1),
                ('hermes-main', 'local', 1784109600.0, 1784109700.0, 'Fix auth race', '/work/hermes-app', '/work', 0),
                ('hermes-subagent', 'subagent', 1784109720.0, 1784109730.0, 'Subagent task', '/work/hermes-app', '/work', 0),
                ('hermes-cron', 'cron', 1784109780.0, 1784109790.0, 'Nightly cron', '/work/hermes-app', '/work', 0),
                ('hermes-oneshot', 'oneshot', 1784109810.0, 1784109820.0, 'Ping check', '/work/hermes-app', '/work', 0),
                ('hermes-hidden', 'local', 1784109840.0, 1784109850.0, 'Hidden bot room', '/work/hermes-app', '/work', 0);

            UPDATE sessions SET hidden = 1 WHERE id = 'hermes-hidden';

            INSERT INTO sessions (id, source, model_config, started_at, title, cwd)
            VALUES ('hermes-delegate', 'cli', '{"_delegate_from":"hermes-main"}', 1784109900.0, 'Legacy delegate', '/work/hermes-app');

            INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_kind, _compressed_summary, message_uid)
            VALUES
                ('hermes-main', 'user', 'Earlier compacted question', 1784109601.0, 0, 1, NULL, 0, 'u1'),
                ('hermes-main', 'assistant', 'Compacted summary', 1784109602.0, 1, 0, NULL, 1, NULL),
                ('hermes-main', 'user', 'Rewound draft prompt', 1784109603.0, 0, 0, NULL, 0, NULL),
                ('hermes-main', 'tool', '{"huge":"tool payload"}', 1784109604.0, 1, 0, NULL, 0, NULL),
                ('hermes-main', 'user', '[IMPORTANT: Background process proc_1 completed normally]', 1784109605.0, 1, 0, 'process_complete', 0, NULL),
                ('hermes-main', 'user', '[IMPORTANT: 2 background processes completed. Treat these results as output]', 1784109605.5, 1, 0, NULL, 0, NULL),
                ('hermes-main', 'user', '[System: Your previous response was truncated]', 1784109606.0, 1, 0, NULL, 0, NULL),
                ('hermes-main', 'user', '[PRIOR CONTEXT — for reference only; not a new message]', 1784109606.1, 1, 0, NULL, 0, NULL),
                ('hermes-main', 'user', '[IMPORTANT: The user has invoked the "code-review" skill]\n# Huge SKILL.md body', 1784109606.8, 1, 0, NULL, 0, NULL),
                ('hermes-main', 'user', '[OUT-OF-BAND USER MESSAGE — a direct message from the user]
Focus on the token refresh path
[/OUT-OF-BAND USER MESSAGE]', 1784109607.0, 1, 0, 'steer', 0, 'u2'),
                ('hermes-main', 'assistant', 'Fixed the mutex around token refresh.', 1784109608.0, 1, 0, NULL, 0, 'a1'),
                ('hermes-main', 'assistant', '[PRIOR CONTEXT — for reference only; not a new message]', 1784109608.5, 1, 0, NULL, 0, NULL),
                ('hermes-main', 'assistant', 'Hidden assistant scaffolding', 1784109609.0, 1, 0, 'hidden', 0, NULL),
                ('hermes-main', 'user', 'Earlier compacted question', 1784109610.0, 1, 0, NULL, 0, 'u1'),

                ('hermes-archived', 'user', 'Archived session fallback title', 1784109665.0, 1, 0, NULL, 0, NULL),
                ('hermes-archived', 'assistant', 'Reply in fallback repo', 1784109670.0, 1, 0, NULL, 0, NULL),

                ('hermes-subagent', 'user', 'Subagent prompt', 1784109725.0, 1, 0, NULL, 0, NULL),
                ('hermes-cron', 'user', 'Cron prompt', 1784109785.0, 1, 0, NULL, 0, NULL),
                ('hermes-oneshot', 'user', 'Reply with exactly: PING', 1784109815.0, 1, 0, NULL, 0, NULL),
                ('hermes-hidden', 'user', 'Hidden prompt', 1784109845.0, 1, 0, NULL, 0, NULL),
                ('hermes-delegate', 'user', 'Legacy delegate prompt', 1784109905.0, 1, 0, NULL, 0, NULL);
            "#,
        )
        .unwrap();

        let adapter = HermesAdapter::new(temp.path().to_path_buf());
        let mut sessions = adapter.find_sessions();
        sessions.sort_by(|a, b| a.id.cmp(&b.id));

        assert_eq!(sessions.len(), 2);

        // Archived sessions remain indexed because they are still resumable.
        let archived = &sessions[0];
        assert_eq!(archived.id, "hermes-archived");
        assert_eq!(archived.title, "Archived session fallback title");
        assert_eq!(archived.directory, "/work/fallback-repo");
        assert_eq!(archived.message_count, 2);

        let main = &sessions[1];
        assert_eq!(main.id, "hermes-main");
        assert_eq!(main.agent, "hermes");
        assert_eq!(main.title, "Fix auth race");
        assert_eq!(main.directory, "/work/hermes-app");
        assert_eq!(main.message_count, 3);
        assert_eq!(
            main.content,
            "» Earlier compacted question\n\n» Focus on the token refresh path\n\n  Fixed the mutex around token refresh."
        );
        assert!(!main.content.contains("Huge SKILL.md"));
        assert!(!main.content.contains("Compacted summary"));
        assert!(!main.content.contains("Rewound draft"));
        assert!(!main.content.contains("tool payload"));
        assert!(!main.content.contains("OUT-OF-BAND"));
        assert!(!main.content.contains("Background process"));
        assert!(!main.content.contains("2 background processes"));
        assert!(!main.content.contains("PRIOR CONTEXT"));
        assert!(!main.content.contains("Hidden assistant"));
    }

    #[test]
    fn collapses_compression_lineage_onto_live_tip_and_keeps_branches_separate() {
        let temp = tempdir().unwrap();
        let db_path = temp.path().join("state.db");
        let conn = create_hermes_db(&db_path);

        conn.execute_batch(
            r#"
            INSERT INTO sessions (id, source, parent_session_id, end_reason, model_config, started_at, ended_at, last_activity_at, title, cwd)
            VALUES
                ('root-1', 'local', NULL, 'compression', NULL, 1784109600.0, 1784109650.0, 1784109650.0, 'Long migration thread', '/work/app'),
                ('tip-2', 'local', 'root-1', 'cli_close', NULL, 1784109651.0, NULL, 1784109700.0, NULL, '/work/app'),
                ('branch-3', 'local', 'root-1', 'cli_close', '{"_branched_from":"root-1"}', 1784109660.0, NULL, 1784109710.0, 'Alternative approach', '/work/app'),
                ('early-4', 'local', 'root-1', 'cli_close', NULL, 1784109620.0, NULL, 1784109630.0, 'Started before compression', '/work/app');

            INSERT INTO messages (session_id, role, content, timestamp, message_uid)
            VALUES
                ('root-1', 'user', 'Original pre-compression prompt', 1784109601.0, 'uid-1'),
                ('root-1', 'assistant', 'Original reply', 1784109602.0, 'uid-2'),
                ('tip-2', 'assistant', 'Original reply', 1784109602.0, 'uid-2'),
                ('tip-2', 'user', 'Post-compression follow-up', 1784109660.0, 'uid-3'),
                ('branch-3', 'user', 'Try SQLite instead', 1784109661.0, 'uid-b1'),
                ('early-4', 'user', 'Unrelated child prompt', 1784109621.0, 'uid-e1');
            "#,
        )
        .unwrap();

        let adapter = HermesAdapter::new(temp.path().to_path_buf());
        let mut sessions = adapter.find_sessions();
        sessions.sort_by(|a, b| a.id.cmp(&b.id));

        assert_eq!(sessions.len(), 3);
        assert_eq!(sessions[0].id, "branch-3");
        assert_eq!(sessions[0].title, "Alternative approach");

        // A child that started before the parent compressed is not a
        // continuation, so it keeps its own title and history.
        assert_eq!(sessions[1].id, "early-4");
        assert_eq!(sessions[1].title, "Started before compression");
        assert_eq!(sessions[1].content, "» Unrelated child prompt");

        // Compression root is projected onto the resumable live tip with
        // inherited title and deduplicated combined history.
        let tip = &sessions[2];
        assert_eq!(tip.id, "tip-2");
        assert_eq!(tip.title, "Long migration thread");
        assert_eq!(tip.message_count, 3);
        assert_eq!(
            tip.content,
            "» Original pre-compression prompt\n\n  Original reply\n\n» Post-compression follow-up"
        );
    }

    #[test]
    fn parses_legacy_minimal_hermes_schema_and_null_active_rows() {
        let temp = tempdir().unwrap();
        let db_path = temp.path().join("state.db");
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE sessions (
                id TEXT PRIMARY KEY,
                source TEXT NOT NULL,
                started_at REAL NOT NULL,
                title TEXT
            );
            CREATE TABLE messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                role TEXT NOT NULL,
                content TEXT,
                timestamp REAL NOT NULL,
                active INTEGER
            );
            INSERT INTO sessions (id, source, started_at, title)
            VALUES ('legacy-1', 'cli', 1784109600.0, 'Legacy Hermes');
            INSERT INTO messages (session_id, role, content, timestamp, active)
            VALUES
                ('legacy-1', 'user', 'Hello legacy', 1784109601.0, NULL),
                ('legacy-1', 'assistant', 'Hi there', 1784109602.0, NULL);
            "#,
        )
        .unwrap();

        let adapter = HermesAdapter::new(temp.path().to_path_buf());
        let sessions = adapter.find_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "legacy-1");
        assert_eq!(sessions[0].title, "Legacy Hermes");
        assert_eq!(sessions[0].directory, "");
        assert_eq!(sessions[0].message_count, 2);
    }

    #[test]
    fn incremental_scan_tracks_parity_updates_renames_revisions_and_hidden_transitions() {
        let temp = tempdir().unwrap();
        let db_path = temp.path().join("state.db");
        let conn = create_hermes_db(&db_path);
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            INSERT INTO sessions (id, source, started_at, last_activity_at, title, cwd)
            VALUES
                ('sess-1', 'local', 1784109600.0, 1784109610.0, 'Initial title', '/work/one'),
                ('sess-2', 'cli', 1784109620.0, 1784109630.0, 'Second session', '/work/two');
            INSERT INTO messages (session_id, role, content, timestamp)
            VALUES
                ('sess-1', 'user', 'First prompt', 1784109605.0),
                ('sess-2', 'user', 'Second prompt', 1784109625.0);
            "#,
        )
        .unwrap();

        let adapter = HermesAdapter::new(temp.path().to_path_buf());
        let full = adapter.find_sessions();
        assert_eq!(full.len(), 2);

        let mut known: KnownSessions = full
            .iter()
            .map(|session| (("hermes".to_string(), session.id.clone()), session.mtime))
            .collect();

        // Parity: immediate incremental scan finds no changes.
        let clean = adapter.find_sessions_incremental(&known);
        assert!(clean.new_or_modified.is_empty());
        assert!(clean.deleted_ids.is_empty());

        // Rename sess-1 without changing last_activity_at, and hide sess-2.
        conn.execute(
            "UPDATE sessions SET title = 'Renamed title' WHERE id = 'sess-1'",
            [],
        )
        .unwrap();
        conn.execute("UPDATE sessions SET hidden = 1 WHERE id = 'sess-2'", [])
            .unwrap();

        let mut streamed = Vec::new();
        let scan =
            adapter.find_sessions_incremental_streaming(&known, &mut |s| streamed.push(s.id));
        assert_eq!(scan.new_or_modified.len(), 1);
        assert_eq!(scan.new_or_modified[0].id, "sess-1");
        assert_eq!(scan.new_or_modified[0].title, "Renamed title");
        assert_eq!(streamed, vec!["sess-1"]);
        assert_eq!(scan.deleted_ids, vec!["sess-2"]);

        // Same-second content rewrite (only `transcript_revision` bumps) and
        // un-hiding sess-2 both re-index cleanly.
        known.remove(&("hermes".to_string(), "sess-2".to_string()));
        known.insert(
            ("hermes".to_string(), "sess-1".to_string()),
            scan.new_or_modified[0].mtime,
        );
        conn.execute(
            "UPDATE messages SET content = 'Edited prompt text' WHERE session_id = 'sess-1'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE sessions SET transcript_revision = transcript_revision + 1 WHERE id = 'sess-1'",
            [],
        )
        .unwrap();
        conn.execute("UPDATE sessions SET hidden = 0 WHERE id = 'sess-2'", [])
            .unwrap();

        let updated = adapter.find_sessions_incremental(&known);
        let mut updated_ids: Vec<_> = updated
            .new_or_modified
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        updated_ids.sort_unstable();
        assert_eq!(updated_ids, ["sess-1", "sess-2"]);
        let edited = updated
            .new_or_modified
            .iter()
            .find(|s| s.id == "sess-1")
            .unwrap();
        assert!(edited.content.contains("Edited prompt text"));
        assert!(updated.deleted_ids.is_empty());
    }

    #[test]
    fn corrupt_or_incomplete_db_retains_known_sessions() {
        let temp = tempdir().unwrap();
        let db_path = temp.path().join("state.db");
        fs::write(&db_path, "not a sqlite database").unwrap();

        let mut known = KnownSessions::new();
        known.insert(("hermes".to_string(), "sess-1".to_string()), 1.0);

        let adapter = HermesAdapter::new(temp.path().to_path_buf());
        let scan = adapter.find_sessions_incremental(&known);
        assert!(scan.new_or_modified.is_empty());
        assert!(scan.deleted_ids.is_empty());

        // Missing messages table also fails safely without deleting.
        fs::remove_file(&db_path).unwrap();
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch("CREATE TABLE sessions (id TEXT PRIMARY KEY, source TEXT NOT NULL);")
            .unwrap();
        drop(conn);

        let missing_table = adapter.find_sessions_incremental(&known);
        assert!(missing_table.new_or_modified.is_empty());
        assert!(missing_table.deleted_ids.is_empty());
    }

    #[test]
    fn builds_resume_commands_and_raw_stats() {
        let temp = tempdir().unwrap();
        let adapter = HermesAdapter::new(temp.path().to_path_buf());
        assert!(!adapter.raw_stats().available);

        let db_path = temp.path().join("state.db");
        let conn = create_hermes_db(&db_path);
        conn.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
        drop(conn);

        let stats = adapter.raw_stats();
        assert!(stats.available);
        assert!(stats.file_count >= 1);
        assert!(stats.total_bytes > 0);
        assert!(stats.data_dir.ends_with("(sqlite)"));

        let session = Session::new(
            "20260715_100000_aaa111",
            "hermes",
            "Title",
            "/work/hermes",
            Local::now(),
            "» Hello",
            1,
        );
        assert!(adapter.supports_yolo());
        assert_eq!(
            adapter.resume_command(&session, false),
            ["hermes", "--resume", "20260715_100000_aaa111"]
        );
        assert_eq!(
            adapter.resume_command(&session, true),
            ["hermes", "--yolo", "--resume", "20260715_100000_aaa111"]
        );
    }
}
