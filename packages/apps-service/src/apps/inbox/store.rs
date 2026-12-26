use super::{
    model::Analysis, AnalyzeRequest, Insight, Run, Scope, Settings, Status, StatusRequest,
};
use crate::core::{app::Migration, error::ApiError};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use serde::{de::DeserializeOwned, Serialize};
use uuid::Uuid;

pub(super) const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    sql: r#"
CREATE TABLE inbox_settings (
  server_id  TEXT NOT NULL,
  account_id TEXT NOT NULL,
  data       TEXT NOT NULL,
  PRIMARY KEY (server_id, account_id)
);

CREATE TABLE inbox_items (
  server_id   TEXT NOT NULL,
  account_id  TEXT NOT NULL,
  id          TEXT NOT NULL,
  panel_id    TEXT NOT NULL,
  thread_id   TEXT NOT NULL,
  message_id  TEXT NOT NULL,
  source_at   INTEGER NOT NULL,
  data        TEXT NOT NULL,
  PRIMARY KEY (server_id, account_id, id),
  UNIQUE (server_id, account_id, panel_id, thread_id, message_id)
);
CREATE INDEX idx_inbox_items_recent ON inbox_items (server_id, account_id, source_at DESC);

CREATE TABLE inbox_runs (
  id         INTEGER PRIMARY KEY,
  server_id  TEXT NOT NULL,
  account_id TEXT NOT NULL,
  at         INTEGER NOT NULL,
  data       TEXT NOT NULL
);
CREATE INDEX idx_inbox_runs_recent ON inbox_runs (server_id, account_id, at DESC, id DESC);

CREATE TABLE inbox_usage (
  server_id  TEXT NOT NULL,
  account_id TEXT NOT NULL,
  day        TEXT NOT NULL,
  tokens     INTEGER NOT NULL,
  PRIMARY KEY (server_id, account_id, day)
);
"#,
}];

#[derive(Serialize)]
pub(super) struct Snapshot {
    pub settings: Settings,
    pub items: Vec<Insight>,
    pub runs: Vec<Run>,
    pub used: i64,
}

fn encode(value: &impl Serialize) -> Result<String, ApiError> {
    serde_json::to_string(value).map_err(|_| ApiError::internal("serialize inbox data"))
}

fn decode<T: DeserializeOwned>(data: &str) -> Result<T, ApiError> {
    serde_json::from_str(data).map_err(|_| ApiError::internal("read inbox data"))
}

pub(super) fn settings(conn: &Connection, scope: &Scope) -> Result<Settings, ApiError> {
    let data = conn
        .query_row(
            "SELECT data FROM inbox_settings WHERE server_id = ?1 AND account_id = ?2",
            params![scope.server_id, scope.account_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    match data {
        Some(data) => decode(&data),
        None => Ok(Settings::default()),
    }
}

pub(super) fn used(conn: &Connection, scope: &Scope, day: &str) -> Result<i64, ApiError> {
    Ok(conn
        .query_row(
            "SELECT tokens FROM inbox_usage WHERE server_id = ?1 AND account_id = ?2 AND day = ?3",
            params![scope.server_id, scope.account_id, day],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or_default())
}

fn recent<T: DeserializeOwned>(
    conn: &Connection,
    scope: &Scope,
    sql: &str,
) -> Result<Vec<T>, ApiError> {
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query(params![scope.server_id, scope.account_id])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let data: &str = row
            .get_ref(0)?
            .as_str()
            .map_err(|_| ApiError::internal("read inbox data"))?;
        result.push(decode(data)?);
    }
    Ok(result)
}

pub(super) fn snapshot(conn: &Connection, scope: &Scope, day: &str) -> Result<Snapshot, ApiError> {
    Ok(Snapshot {
        settings: settings(conn, scope)?,
        items: recent(
            conn,
            scope,
            "SELECT data FROM inbox_items WHERE server_id = ?1 AND account_id = ?2
             ORDER BY source_at DESC, rowid DESC LIMIT 300",
        )?,
        runs: recent(
            conn,
            scope,
            "SELECT data FROM inbox_runs WHERE server_id = ?1 AND account_id = ?2
             ORDER BY at DESC, id DESC LIMIT 50",
        )?,
        used: used(conn, scope, day)?,
    })
}

pub(super) fn save_settings(
    conn: &mut Connection,
    scope: &Scope,
    value: &Settings,
) -> Result<(), ApiError> {
    let tx = conn.transaction()?;
    let encoded = encode(value)?;
    tx.execute(
        "DELETE FROM inbox_items WHERE server_id = ?1 AND account_id = ?2 AND panel_id <> ''
         AND NOT EXISTS (SELECT 1 FROM json_each(?3, '$.panels') AS panel
         WHERE json_extract(panel.value, '$.id') = inbox_items.panel_id
         AND json_extract(panel.value, '$.threadId') IN ('', inbox_items.thread_id))",
        params![scope.server_id, scope.account_id, encoded],
    )?;
    tx.execute(
        "INSERT INTO inbox_settings (server_id, account_id, data) VALUES (?1, ?2, ?3)
         ON CONFLICT (server_id, account_id) DO UPDATE SET data = excluded.data",
        params![scope.server_id, scope.account_id, encoded],
    )?;
    tx.commit()?;
    Ok(())
}

fn save_findings(
    tx: &Transaction<'_>,
    scope: &Scope,
    request: &AnalyzeRequest,
    analysis: Analysis,
) -> Result<usize, ApiError> {
    let mut insert = tx.prepare_cached(
        "INSERT INTO inbox_items (server_id, account_id, id, panel_id, thread_id, message_id, source_at, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (server_id, account_id, panel_id, thread_id, message_id) DO NOTHING",
    )?;
    let mut added = 0;
    for finding in analysis.findings {
        let item = Insight {
            id: Uuid::new_v4().to_string(),
            panel_id: request.panel_id.clone(),
            source: request.messages[finding.index].clone(),
            title: finding.title,
            detail: finding.detail,
            suggestion: finding.suggestion,
            important: finding.important,
            todo: finding.todo,
            status: Status::Pending,
        };
        added += insert.execute(params![
            scope.server_id,
            scope.account_id,
            item.id,
            item.panel_id,
            item.source.thread_id,
            item.source.message_id,
            item.source.at,
            encode(&item)?,
        ])?;
    }
    Ok(added)
}

pub(super) fn finish_analysis(
    conn: &mut Connection,
    scope: &Scope,
    day: &str,
    at: i64,
    request: AnalyzeRequest,
    outcome: Result<Analysis, super::model::AnalysisFailure>,
) -> Result<(), ApiError> {
    let tx = conn.transaction()?;
    let (messages, found, tokens, error) = match outcome {
        Ok(analysis) => {
            let (messages, tokens) = (analysis.messages, analysis.tokens);
            let found = save_findings(&tx, scope, &request, analysis)?;
            (messages, found, tokens, String::new())
        }
        Err(error) => (error.messages, 0, error.tokens, error.code.to_owned()),
    };
    if tokens > 0 {
        tx.execute(
                "INSERT INTO inbox_usage (server_id, account_id, day, tokens) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (server_id, account_id, day) DO UPDATE SET tokens = tokens + excluded.tokens",
                params![scope.server_id, scope.account_id, day, tokens],
            )?;
    }
    let run = Run {
        at,
        model: super::model::name(),
        latest_source_at: request
            .messages
            .iter()
            .map(|m| m.at)
            .max()
            .unwrap_or_default(),
        messages,
        found,
        tokens,
        error,
        panel_id: request.panel_id,
    };
    tx.execute(
        "INSERT INTO inbox_runs (server_id, account_id, at, data) VALUES (?1, ?2, ?3, ?4)",
        params![scope.server_id, scope.account_id, at, encode(&run)?],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn set_status(
    conn: &Connection,
    scope: &Scope,
    request: StatusRequest,
) -> Result<(), ApiError> {
    let updated = conn.execute(
        "UPDATE inbox_items SET data = json_set(data, '$.status', json(?4))
         WHERE server_id = ?1 AND account_id = ?2 AND id = ?3",
        params![
            scope.server_id,
            scope.account_id,
            request.id,
            encode(&request.status)?
        ],
    )?;
    if updated == 0 {
        return Err(ApiError::not_found("inbox item not found"));
    }
    Ok(())
}

pub(super) fn clear_data(conn: &mut Connection, scope: &Scope) -> Result<(), ApiError> {
    let tx = conn.transaction()?;
    tx.execute(
        "DELETE FROM inbox_items WHERE server_id = ?1 AND account_id = ?2",
        params![scope.server_id, scope.account_id],
    )?;
    tx.execute(
        "DELETE FROM inbox_runs WHERE server_id = ?1 AND account_id = ?2",
        params![scope.server_id, scope.account_id],
    )?;
    tx.commit()?;
    Ok(())
}
