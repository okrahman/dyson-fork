//! The search index: SQLite with FTS5 at a caller-supplied hidden path.
//!
//! It is derived. Segments are the record; the index is rebuilt for an
//! investigation whenever its recorded segment lengths and hashes disagree
//! with the files, and from scratch when it is missing or of another
//! schema. Every row carries the owning user's key, and every query here
//! filters on it.

use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};
use sqlx::{Row, Sqlite, Transaction};

use crate::authz::LinkState;
use crate::error::Result;
use crate::model::{Event, EventKind, RefKind};
use crate::segment::SegmentState;
use crate::targets::{Relation, TargetKey, TargetType};
use crate::tasks::TaskRow;

/// Bumped when the schema changes: an index of another version is dropped
/// and rebuilt from the segments. 2: board tasks.
const VERSION: &str = "2";

const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS segments (
        inv TEXT NOT NULL, name TEXT NOT NULL, len INTEGER NOT NULL, sha256 TEXT NOT NULL,
        PRIMARY KEY (inv, name))",
    "CREATE TABLE IF NOT EXISTS events (
        row INTEGER PRIMARY KEY,
        user_key TEXT NOT NULL, inv TEXT NOT NULL, epoch INTEGER NOT NULL, seq INTEGER NOT NULL,
        id TEXT NOT NULL UNIQUE, kind TEXT NOT NULL, actor_kind TEXT NOT NULL,
        actor_key TEXT NOT NULL, run_id TEXT, thread_id TEXT NOT NULL, at TEXT NOT NULL,
        idempotency_key TEXT, source_key TEXT, line TEXT NOT NULL,
        UNIQUE (inv, seq))",
    "CREATE UNIQUE INDEX IF NOT EXISTS events_idempotency
        ON events (inv, actor_key, idempotency_key) WHERE idempotency_key IS NOT NULL",
    "CREATE UNIQUE INDEX IF NOT EXISTS events_source_key
        ON events (inv, source_key) WHERE source_key IS NOT NULL",
    "CREATE INDEX IF NOT EXISTS events_thread ON events (inv, thread_id, seq)",
    "CREATE INDEX IF NOT EXISTS events_kind ON events (inv, kind, seq)",
    "CREATE INDEX IF NOT EXISTS events_recent ON events (user_key, at, inv, epoch, seq)",
    "CREATE VIRTUAL TABLE IF NOT EXISTS events_fts USING fts5(
        text, excerpt, tokenize = 'unicode61 remove_diacritics 2')",
    "CREATE TABLE IF NOT EXISTS targets (
        target_id TEXT PRIMARY KEY, user_key TEXT NOT NULL, inv TEXT NOT NULL,
        type TEXT NOT NULL, value TEXT NOT NULL, display TEXT NOT NULL, seq INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS targets_key ON targets (user_key, type, value)",
    "CREATE UNIQUE INDEX IF NOT EXISTS targets_inv_key ON targets (inv, type, value)",
    "CREATE TABLE IF NOT EXISTS tags (
        event_row INTEGER NOT NULL, user_key TEXT NOT NULL, inv TEXT NOT NULL,
        type TEXT NOT NULL, value TEXT NOT NULL,
        version TEXT, branch TEXT, \"commit\" TEXT)",
    "CREATE INDEX IF NOT EXISTS tags_key ON tags (user_key, type, value)",
    "CREATE INDEX IF NOT EXISTS tags_event ON tags (event_row)",
    "CREATE TABLE IF NOT EXISTS links (
        inv TEXT NOT NULL, key TEXT NOT NULL, user_key TEXT NOT NULL,
        link TEXT NOT NULL, rel TEXT NOT NULL,
        from_target TEXT NOT NULL, from_type TEXT NOT NULL, from_value TEXT NOT NULL,
        to_target TEXT, to_type TEXT NOT NULL, to_value TEXT NOT NULL,
        state TEXT NOT NULL, version TEXT, first_event TEXT NOT NULL,
        state_event TEXT NOT NULL, proposer TEXT NOT NULL, run_id TEXT,
        PRIMARY KEY (inv, key))",
    "CREATE INDEX IF NOT EXISTS links_from ON links (user_key, from_type, from_value)",
    "CREATE INDEX IF NOT EXISTS links_to ON links (user_key, to_type, to_value)",
    // Board tasks folded from their events (`tasks::TaskRow` as JSON). The
    // state is derived when read, never stored.
    "CREATE TABLE IF NOT EXISTS tasks (
        task_id TEXT PRIMARY KEY, user_key TEXT NOT NULL, inv TEXT NOT NULL,
        seq INTEGER NOT NULL, row TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS tasks_inv ON tasks (user_key, inv, seq)",
];

const TABLES: [&str; 8] = [
    "meta",
    "segments",
    "events",
    "events_fts",
    "targets",
    "tags",
    "links",
    "tasks",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetRow {
    pub id: String,
    pub investigation: String,
    pub key: TargetKey,
    pub display: String,
}

/// An alias or relation in its state in force.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LinkRow {
    pub investigation: String,
    /// `alias` or `relation`.
    pub link: String,
    /// `alias`, or the relation name.
    pub rel: String,
    pub from_target: String,
    pub from: TargetKey,
    pub to_target: Option<String>,
    pub to: TargetKey,
    pub state: LinkState,
    pub version: Option<String>,
    /// The event that first stated it.
    pub first_event: String,
    /// The event that set the state in force.
    pub state_event: String,
    /// The actor kind that first stated it.
    pub proposer: String,
    pub run_id: Option<String>,
}

/// One investigation to rebuild.
pub(crate) struct Rebuild<'a> {
    pub user_key: &'a str,
    pub inv: &'a str,
    pub history: &'a [(String, Event)],
    pub segments: &'a [SegmentState],
}

pub(crate) struct Index {
    pub(crate) pool: SqlitePool,
}

pub(crate) fn unsigned(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

fn int(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(crate) fn decode(line: &str) -> Result<Event> {
    Ok(serde_json::from_str(line)?)
}

fn string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// What FTS sees of an event: body text, finding and task titles, task
/// labels, tool names and argument summaries; and separately the tool
/// result excerpt, which only the operator searches.
fn fts_text(event: &Event) -> (String, String) {
    let mut text = event.body.clone();
    for key in ["title", "tool"] {
        if let Some(value) = string(&event.data, key) {
            text.push('\n');
            text.push_str(&value);
        }
    }
    if let Some(Value::Object(labels)) = event.data.get("labels") {
        for (name, value) in labels {
            text.push('\n');
            text.push_str(name);
            if let Some(value) = value.as_str() {
                text.push(' ');
                text.push_str(value);
            }
        }
    }
    if let Some(Value::Object(arguments)) = event.data.get("arguments") {
        for (name, value) in arguments {
            text.push('\n');
            text.push_str(name);
            if let Some(value) = value.as_str() {
                text.push(' ');
                text.push_str(value);
            }
        }
    }
    let excerpt = string(&event.data, "result_excerpt").unwrap_or_default();
    (text, excerpt)
}

pub(crate) fn link_row(row: &sqlx::sqlite::SqliteRow) -> Option<LinkRow> {
    let kind = |column: &str| TargetType::parse(&row.get::<String, _>(column));
    let state = match row.get::<String, _>("state").as_str() {
        "proposed" => LinkState::Proposed,
        "confirmed" => LinkState::Confirmed,
        "rejected" => LinkState::Rejected,
        _ => return None,
    };
    Some(LinkRow {
        investigation: row.get("inv"),
        link: row.get("link"),
        rel: row.get("rel"),
        from_target: row.get("from_target"),
        from: TargetKey::new(kind("from_type")?, row.get::<String, _>("from_value")),
        to_target: row.get("to_target"),
        to: TargetKey::new(kind("to_type")?, row.get::<String, _>("to_value")),
        state,
        version: row.get("version"),
        first_event: row.get("first_event"),
        state_event: row.get("state_event"),
        proposer: row.get("proposer"),
        run_id: row.get("run_id"),
    })
}

pub(crate) fn target_row(row: &sqlx::sqlite::SqliteRow) -> Option<TargetRow> {
    Some(TargetRow {
        id: row.get("target_id"),
        investigation: row.get("inv"),
        key: TargetKey::new(
            TargetType::parse(&row.get::<String, _>("type"))?,
            row.get::<String, _>("value"),
        ),
        display: row.get("display"),
    })
}

impl Index {
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let options = SqliteConnectOptions::from_str("sqlite://")?
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(10));
        // One connection: every index write happens under an investigation
        // lock and the index is small; this rules out SQLITE_BUSY between
        // our own connections.
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let index = Self { pool };
        index.prepare().await?;
        Ok(index)
    }

    async fn prepare(&self) -> Result<()> {
        // A missing or unreadable meta table means "no index yet".
        let version: Option<String> =
            sqlx::query_scalar("SELECT value FROM meta WHERE key = 'version'")
                .fetch_optional(&self.pool)
                .await
                .unwrap_or_default();
        if version.as_deref() != Some(VERSION) {
            for table in TABLES {
                sqlx::query(&format!("DROP TABLE IF EXISTS {table}"))
                    .execute(&self.pool)
                    .await?;
            }
        }
        for statement in SCHEMA {
            sqlx::query(statement).execute(&self.pool).await?;
        }
        sqlx::query("INSERT OR REPLACE INTO meta (key, value) VALUES ('version', ?)")
            .bind(VERSION)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The segment lengths and hashes the index was built from.
    pub async fn segments(&self, inv: &str) -> Result<Vec<(String, u64, String)>> {
        let rows =
            sqlx::query("SELECT name, len, sha256 FROM segments WHERE inv = ? ORDER BY name")
                .bind(inv)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .iter()
            .map(|row| {
                (
                    row.get::<String, _>("name"),
                    unsigned(row.get::<i64, _>("len")),
                    row.get::<String, _>("sha256"),
                )
            })
            .collect())
    }

    /// Whether the index agrees with these segment files.
    pub async fn fresh(&self, inv: &str, segments: &[SegmentState]) -> Result<bool> {
        let mut disk: Vec<(String, u64, String)> = segments
            .iter()
            .map(|s| (s.name.clone(), s.len, s.sha256.clone()))
            .collect();
        disk.sort();
        Ok(disk == self.segments(inv).await?)
    }

    /// Every investigation the index holds rows for.
    pub async fn investigations(&self) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT inv FROM segments UNION SELECT inv FROM events UNION SELECT inv FROM targets",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    async fn delete(tx: &mut Transaction<'_, Sqlite>, inv: &str) -> Result<()> {
        sqlx::query("DELETE FROM events_fts WHERE rowid IN (SELECT row FROM events WHERE inv = ?)")
            .bind(inv)
            .execute(&mut **tx)
            .await?;
        for table in ["events", "tags", "targets", "links", "tasks", "segments"] {
            sqlx::query(&format!("DELETE FROM {table} WHERE inv = ?"))
                .bind(inv)
                .execute(&mut **tx)
                .await?;
        }
        Ok(())
    }

    pub async fn remove(&self, inv: &str) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        Self::delete(&mut tx, inv).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Rebuild several investigations at once, in ID order: every event
    /// (and so every target) first, then the tags, so a tag naming a target
    /// in another rebuilt investigation is never lost to ordering.
    pub async fn replace_all(&self, items: &[Rebuild<'_>]) -> Result<()> {
        let mut items: Vec<&Rebuild<'_>> = items.iter().collect();
        items.sort_by(|a, b| a.inv.cmp(b.inv));
        let mut tx = self.pool.begin().await?;
        for item in &items {
            Self::delete(&mut tx, item.inv).await?;
        }
        for item in &items {
            for (line, event) in item.history {
                Self::insert(&mut tx, item.user_key, item.inv, line, event, false).await?;
            }
            for segment in item.segments {
                Self::segment(
                    &mut tx,
                    item.inv,
                    &segment.name,
                    segment.len,
                    &segment.sha256,
                )
                .await?;
            }
        }
        for item in &items {
            for (_, event) in item.history {
                if !event.refs.iter().any(|r| r.kind == RefKind::Target) {
                    continue;
                }
                let row: i64 = sqlx::query_scalar("SELECT row FROM events WHERE id = ?")
                    .bind(&event.id)
                    .fetch_one(&mut *tx)
                    .await?;
                Self::tag(&mut tx, row, item.user_key, item.inv, event).await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Rebuild one investigation's rows from its verified history.
    pub async fn replace(
        &self,
        user_key: &str,
        inv: &str,
        history: &[(String, Event)],
        segments: &[SegmentState],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        Self::delete(&mut tx, inv).await?;
        for (line, event) in history {
            Self::insert(&mut tx, user_key, inv, line, event, true).await?;
        }
        for segment in segments {
            Self::segment(&mut tx, inv, &segment.name, segment.len, &segment.sha256).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Add newly appended events and the segments' new lengths and hashes.
    pub async fn append(
        &self,
        user_key: &str,
        inv: &str,
        events: &[(String, Event)],
        segments: &[(String, u64, String)],
    ) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for (line, event) in events {
            Self::insert(&mut tx, user_key, inv, line, event, true).await?;
        }
        for (name, len, sha) in segments {
            Self::segment(&mut tx, inv, name, *len, sha).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn segment(
        tx: &mut Transaction<'_, Sqlite>,
        inv: &str,
        name: &str,
        len: u64,
        sha: &str,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO segments (inv, name, len, sha256) VALUES (?, ?, ?, ?)
             ON CONFLICT (inv, name) DO UPDATE SET len = excluded.len, sha256 = excluded.sha256",
        )
        .bind(inv)
        .bind(name)
        .bind(int(len))
        .bind(sha)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    async fn target_in(
        tx: &mut Transaction<'_, Sqlite>,
        target_id: &str,
    ) -> Result<Option<TargetRow>> {
        let row = sqlx::query("SELECT * FROM targets WHERE target_id = ?")
            .bind(target_id)
            .fetch_optional(&mut **tx)
            .await?;
        Ok(row.as_ref().and_then(target_row))
    }

    /// Tag an event with the targets its refs name (which may be in
    /// another of the user's investigations).
    async fn tag(
        tx: &mut Transaction<'_, Sqlite>,
        row: i64,
        user_key: &str,
        inv: &str,
        event: &Event,
    ) -> Result<()> {
        for reference in event.refs.iter().filter(|r| r.kind == RefKind::Target) {
            let Some(target) = Self::target_in(tx, &reference.id).await? else {
                continue;
            };
            sqlx::query(
                "INSERT INTO tags (event_row, user_key, inv, type, value, version, branch, \"commit\")
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(row)
            .bind(user_key)
            .bind(inv)
            .bind(target.key.kind.as_str())
            .bind(&target.key.value)
            .bind(&reference.version)
            .bind(&reference.branch)
            .bind(&reference.commit)
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    async fn insert(
        tx: &mut Transaction<'_, Sqlite>,
        user_key: &str,
        inv: &str,
        line: &str,
        event: &Event,
        tags: bool,
    ) -> Result<()> {
        let run_id = event
            .actor
            .run_id
            .clone()
            .or_else(|| string(&event.data, "run_id"));
        let row: i64 = sqlx::query_scalar(
            "INSERT INTO events (user_key, inv, epoch, seq, id, kind, actor_kind, actor_key,
                run_id, thread_id, at, idempotency_key, source_key, line)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING row",
        )
        .bind(user_key)
        .bind(inv)
        .bind(int(event.epoch))
        .bind(int(event.seq))
        .bind(&event.id)
        .bind(event.kind.as_str())
        .bind(event.actor.kind.as_str())
        .bind(event.actor.key())
        .bind(run_id)
        .bind(&event.thread_id)
        .bind(&event.at)
        .bind(&event.idempotency_key)
        .bind(&event.source_key)
        .bind(line)
        .fetch_one(&mut **tx)
        .await?;
        let (text, excerpt) = fts_text(event);
        if !text.is_empty() || !excerpt.is_empty() {
            sqlx::query("INSERT INTO events_fts (rowid, text, excerpt) VALUES (?, ?, ?)")
                .bind(row)
                .bind(text)
                .bind(excerpt)
                .execute(&mut **tx)
                .await?;
        }
        if tags {
            Self::tag(tx, row, user_key, inv, event).await?;
        }
        match event.kind {
            EventKind::TargetCreated => {
                sqlx::query(
                    "INSERT OR IGNORE INTO targets (target_id, user_key, inv, type, value, display, seq)
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                )
                .bind(&event.id)
                .bind(user_key)
                .bind(inv)
                .bind(string(&event.data, "type"))
                .bind(string(&event.data, "value"))
                .bind(string(&event.data, "display").unwrap_or_default())
                .bind(int(event.seq))
                .execute(&mut **tx)
                .await?;
            }
            EventKind::TargetAlias | EventKind::TargetRelation => {
                Self::link(tx, user_key, inv, event).await?;
            }
            EventKind::TaskCreated => {
                if let Some(task) = TaskRow::created(event) {
                    sqlx::query(
                        "INSERT OR REPLACE INTO tasks (task_id, user_key, inv, seq, row)
                         VALUES (?, ?, ?, ?, ?)",
                    )
                    .bind(&task.id)
                    .bind(user_key)
                    .bind(inv)
                    .bind(int(task.seq))
                    .bind(serde_json::to_string(&task)?)
                    .execute(&mut **tx)
                    .await?;
                }
            }
            EventKind::TaskClaimed | EventKind::TaskReleased | EventKind::TaskCompleted => {
                Self::fold_task(tx, inv, event).await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Fold a claim, release or completion into its task's row.
    async fn fold_task(tx: &mut Transaction<'_, Sqlite>, inv: &str, event: &Event) -> Result<()> {
        let Some(task_id) = string(&event.data, "task") else {
            return Ok(());
        };
        let row: Option<String> =
            sqlx::query_scalar("SELECT row FROM tasks WHERE inv = ? AND task_id = ?")
                .bind(inv)
                .bind(&task_id)
                .fetch_optional(&mut **tx)
                .await?;
        let Some(mut task) = row.and_then(|row| serde_json::from_str::<TaskRow>(&row).ok()) else {
            return Ok(());
        };
        task.apply(event);
        sqlx::query("UPDATE tasks SET row = ? WHERE inv = ? AND task_id = ?")
            .bind(serde_json::to_string(&task)?)
            .bind(inv)
            .bind(&task_id)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    /// Fold an alias or relation event into the state in force. A proposal
    /// never changes a confirmed or rejected link; the operator's
    /// confirmation or rejection always sets it.
    async fn link(
        tx: &mut Transaction<'_, Sqlite>,
        user_key: &str,
        inv: &str,
        event: &Event,
    ) -> Result<()> {
        let Some(state) = string(&event.data, "state") else {
            return Ok(());
        };
        let (link, rel, from_target, to_target, to_key) = if event.kind == EventKind::TargetAlias {
            let (Some(target), Some(alias)) =
                (string(&event.data, "target"), string(&event.data, "alias"))
            else {
                return Ok(());
            };
            let Some(row) = Self::target_in(tx, &target).await? else {
                return Ok(());
            };
            let key = TargetKey::new(row.key.kind, alias);
            ("alias", "alias".to_owned(), target, None, key)
        } else {
            let (Some(rel), Some(from), Some(to)) = (
                string(&event.data, "relation"),
                string(&event.data, "from"),
                string(&event.data, "to"),
            ) else {
                return Ok(());
            };
            let Some(row) = Self::target_in(tx, &to).await? else {
                return Ok(());
            };
            ("relation", rel, from, Some(to), row.key)
        };
        let Some(from_row) = Self::target_in(tx, &from_target).await? else {
            return Ok(());
        };
        let symmetric = Relation::parse(&rel).is_some_and(Relation::symmetric);
        let key = match &to_target {
            Some(to) if symmetric && to < &from_target => format!("{rel}|{to}|{from_target}"),
            Some(to) => format!("{rel}|{from_target}|{to}"),
            None => format!("alias|{from_target}|{}", to_key.value),
        };
        let conflict = if state == LinkState::Proposed.as_str() {
            "DO NOTHING"
        } else {
            "DO UPDATE SET state = excluded.state, state_event = excluded.state_event,
                version = excluded.version"
        };
        sqlx::query(&format!(
            "INSERT INTO links (inv, key, user_key, link, rel, from_target, from_type, from_value,
                to_target, to_type, to_value, state, version, first_event, state_event, proposer, run_id)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (inv, key) {conflict}"
        ))
        .bind(inv)
        .bind(key)
        .bind(user_key)
        .bind(link)
        .bind(&rel)
        .bind(&from_target)
        .bind(from_row.key.kind.as_str())
        .bind(&from_row.key.value)
        .bind(&to_target)
        .bind(to_key.kind.as_str())
        .bind(&to_key.value)
        .bind(&state)
        .bind(string(&event.data, "version"))
        .bind(&event.id)
        .bind(&event.id)
        .bind(event.actor.kind.as_str())
        .bind(string(&event.data, "run_id"))
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    // ---- lookups, always scoped by user key or by an investigation the
    // caller has already checked ----

    pub async fn event(&self, user_key: &str, id: &str) -> Result<Option<Event>> {
        let line: Option<String> =
            sqlx::query_scalar("SELECT line FROM events WHERE user_key = ? AND id = ?")
                .bind(user_key)
                .bind(id)
                .fetch_optional(&self.pool)
                .await?;
        line.as_deref().map(decode).transpose()
    }

    pub async fn by_idempotency(
        &self,
        inv: &str,
        actor_key: &str,
        key: &str,
    ) -> Result<Option<Event>> {
        let line: Option<String> = sqlx::query_scalar(
            "SELECT line FROM events WHERE inv = ? AND actor_key = ? AND idempotency_key = ?",
        )
        .bind(inv)
        .bind(actor_key)
        .bind(key)
        .fetch_optional(&self.pool)
        .await?;
        line.as_deref().map(decode).transpose()
    }

    pub async fn by_source_key(&self, inv: &str, key: &str) -> Result<Option<Event>> {
        let line: Option<String> =
            sqlx::query_scalar("SELECT line FROM events WHERE inv = ? AND source_key = ?")
                .bind(inv)
                .bind(key)
                .fetch_optional(&self.pool)
                .await?;
        line.as_deref().map(decode).transpose()
    }

    async fn lines<'a>(
        &self,
        query: sqlx::query::QueryScalar<'a, Sqlite, String, sqlx::sqlite::SqliteArguments<'a>>,
    ) -> Result<Vec<Event>> {
        query
            .fetch_all(&self.pool)
            .await?
            .iter()
            .map(|line| decode(line))
            .collect()
    }

    pub async fn events_after(
        &self,
        user_key: &str,
        inv: &str,
        after: u64,
        limit: u32,
    ) -> Result<Vec<Event>> {
        self.lines(
            sqlx::query_scalar(
                "SELECT line FROM events WHERE user_key = ? AND inv = ? AND seq > ? ORDER BY seq LIMIT ?",
            )
            .bind(user_key)
            .bind(inv)
            .bind(int(after))
            .bind(limit),
        )
        .await
    }

    pub async fn thread(
        &self,
        user_key: &str,
        inv: &str,
        thread_id: &str,
        after: u64,
        limit: u32,
    ) -> Result<Vec<Event>> {
        self.lines(
            sqlx::query_scalar(
                "SELECT line FROM events WHERE user_key = ? AND inv = ? AND thread_id = ? AND seq > ?
                 ORDER BY seq LIMIT ?",
            )
            .bind(user_key)
            .bind(inv)
            .bind(thread_id)
            .bind(int(after))
            .bind(limit),
        )
        .await
    }

    pub async fn of_kinds(
        &self,
        user_key: &str,
        inv: &str,
        kinds: &[EventKind],
    ) -> Result<Vec<Event>> {
        let kinds: Vec<&str> = kinds.iter().map(|kind| kind.as_str()).collect();
        self.lines(
            sqlx::query_scalar(
                "SELECT line FROM events WHERE user_key = ? AND inv = ?
                   AND kind IN (SELECT value FROM json_each(?)) ORDER BY seq",
            )
            .bind(user_key)
            .bind(inv)
            .bind(serde_json::to_string(&kinds)?),
        )
        .await
    }

    /// A task's claims, releases and completions, in order.
    pub async fn task_events(
        &self,
        user_key: &str,
        inv: &str,
        task_id: &str,
    ) -> Result<Vec<Event>> {
        self.lines(
            sqlx::query_scalar(
                "SELECT line FROM events WHERE user_key = ? AND inv = ? AND thread_id = ?
                   AND kind IN ('task_claimed', 'task_released', 'task_completed') ORDER BY seq",
            )
            .bind(user_key)
            .bind(inv)
            .bind(task_id),
        )
        .await
    }

    /// Every task row of an investigation, oldest first.
    pub async fn tasks(&self, user_key: &str, inv: &str) -> Result<Vec<TaskRow>> {
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT row FROM tasks WHERE user_key = ? AND inv = ? ORDER BY seq")
                .bind(user_key)
                .bind(inv)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows
            .iter()
            .filter_map(|row| serde_json::from_str(row).ok())
            .collect())
    }

    /// The newest `limit` questions with nothing after them in their
    /// thread, and how many such questions there are.
    pub async fn open_questions(
        &self,
        user_key: &str,
        inv: &str,
        limit: u32,
    ) -> Result<(Vec<Event>, u64)> {
        const OPEN: &str =
            "FROM events e WHERE e.user_key = ? AND e.inv = ? AND e.kind = 'question'
            AND NOT EXISTS (SELECT 1 FROM events r WHERE r.inv = e.inv AND r.thread_id = e.thread_id
                              AND r.seq > e.seq)";
        let count: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) {OPEN}"))
            .bind(user_key)
            .bind(inv)
            .fetch_one(&self.pool)
            .await?;
        let events = self
            .lines(
                sqlx::query_scalar(&format!("SELECT e.line {OPEN} ORDER BY e.seq DESC LIMIT ?"))
                    .bind(user_key)
                    .bind(inv)
                    .bind(limit),
            )
            .await?;
        Ok((events, unsigned(count)))
    }

    pub async fn count(&self, user_key: &str, inv: &str) -> Result<u64> {
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM events WHERE user_key = ? AND inv = ?")
                .bind(user_key)
                .bind(inv)
                .fetch_one(&self.pool)
                .await?;
        Ok(unsigned(count))
    }

    pub async fn target(
        &self,
        user_key: &str,
        inv: &str,
        target_id: &str,
    ) -> Result<Option<TargetRow>> {
        let row =
            sqlx::query("SELECT * FROM targets WHERE user_key = ? AND inv = ? AND target_id = ?")
                .bind(user_key)
                .bind(inv)
                .bind(target_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.as_ref().and_then(target_row))
    }

    pub async fn target_by_key(&self, inv: &str, key: &TargetKey) -> Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT target_id FROM targets WHERE inv = ? AND type = ? AND value = ?",
        )
        .bind(inv)
        .bind(key.kind.as_str())
        .bind(&key.value)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub async fn targets(&self, user_key: &str, inv: &str) -> Result<Vec<TargetRow>> {
        let rows = sqlx::query("SELECT * FROM targets WHERE user_key = ? AND inv = ? ORDER BY seq")
            .bind(user_key)
            .bind(inv)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows.iter().filter_map(target_row).collect())
    }

    pub async fn links(&self, user_key: &str, inv: &str) -> Result<Vec<LinkRow>> {
        let rows =
            sqlx::query("SELECT * FROM links WHERE user_key = ? AND inv = ? ORDER BY first_event")
                .bind(user_key)
                .bind(inv)
                .fetch_all(&self.pool)
                .await?;
        Ok(rows.iter().filter_map(link_row).collect())
    }

    pub async fn finding_by_key(
        &self,
        user_key: &str,
        inv: &str,
        run_id: &str,
        native_id: &str,
    ) -> Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM events WHERE user_key = ? AND inv = ? AND kind = 'finding_created'
               AND json_extract(line, '$.data.run_id') = ? AND json_extract(line, '$.data.native_id') = ?",
        )
        .bind(user_key)
        .bind(inv)
        .bind(run_id)
        .bind(native_id)
        .fetch_optional(&self.pool)
        .await?)
    }
}
