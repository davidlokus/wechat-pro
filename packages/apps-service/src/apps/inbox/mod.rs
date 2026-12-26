use crate::core::{
    app::{AppContext, AppManifest, AppModule, Migration},
    db::DbPool,
    error::ApiError,
};
use axum::{
    extract::{Query, State as AxumState},
    routing::{delete, get, post},
    Json, Router,
};
use jiff::Zoned;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};
use tokio::sync::{Mutex, OwnedMutexGuard};
use uuid::Uuid;

mod model;
mod store;

#[cfg(test)]
mod tests;

pub(super) struct InboxApp;

impl AppModule for InboxApp {
    fn id(&self) -> &'static str {
        "inbox"
    }

    fn manifest(&self) -> AppManifest {
        AppManifest {
            id: self.id(),
            name: "Personal Assistant",
            version: "0.1.0",
        }
    }

    fn migrations(&self) -> &'static [Migration] {
        store::MIGRATIONS
    }

    fn router(&self, ctx: AppContext) -> Router {
        Router::new()
            .route("/state", get(get_state))
            .route("/settings", post(save_settings))
            .route("/analyze", post(analyze))
            .route("/status", post(set_status))
            .route("/data", delete(clear_data))
            .with_state(InboxContext {
                db: ctx.db,
                mutations: Arc::default(),
            })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
struct Scope {
    #[serde(default)]
    server_id: String,
    account_id: String,
}

impl Scope {
    fn normalized(self) -> Result<Self, ApiError> {
        let account_id = self.account_id.trim();
        if account_id.is_empty() {
            return Err(ApiError::bad_request("accountId is required"));
        }
        Ok(Self {
            server_id: self.server_id.trim().to_owned(),
            account_id: account_id.to_owned(),
        })
    }
}

#[derive(Clone)]
struct InboxContext {
    db: DbPool,
    mutations: Arc<Mutex<HashMap<Scope, Weak<Mutex<()>>>>>,
}

impl InboxContext {
    // Keep the settings, budget check and inference result ordered against writes and clears
    // for this inbox, without holding SQLite open during inference or blocking other accounts.
    async fn lock_scope(&self, scope: &Scope) -> OwnedMutexGuard<()> {
        let lock = {
            let mut mutations = self.mutations.lock().await;
            if let Some(lock) = mutations.get(scope).and_then(Weak::upgrade) {
                lock
            } else {
                mutations.retain(|_, lock| lock.strong_count() != 0);
                let lock = Arc::new(Mutex::new(()));
                mutations.insert(scope.clone(), Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Source {
    pub thread_id: String,
    pub message_id: String,
    pub server_id: String,
    pub sender: String,
    pub chat: String,
    pub text: String,
    pub at: i64,
    pub is_self: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Settings {
    pub limit: i64,
    pub memory: String,
    pub panels: Vec<Panel>,
    pub thread_ids: Vec<String>,
    pub hours: i64,
    pub interval: i64,
    #[serde(default)]
    pub schedule_model: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Panel {
    pub id: String,
    pub name: String,
    pub rule: String,
    #[serde(default)]
    pub thread_id: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            limit: 50_000,
            memory: String::new(),
            panels: Vec::new(),
            thread_ids: Vec::new(),
            hours: 24,
            interval: 0,
            schedule_model: String::new(),
        }
    }
}

impl Settings {
    fn validate(&self) -> Result<(), ApiError> {
        if !(1_000..=1_000_000).contains(&self.limit) || exceeds(&self.memory, 1_000) {
            return Err(ApiError::bad_request(
                "invalid daily limit or memory length",
            ));
        }
        if !matches!(self.hours, 1 | 6 | 24 | 72 | 168)
            || !matches!(self.interval, 0 | 5 | 15 | 60)
            || (self.interval != 0 && self.thread_ids.is_empty())
        {
            return Err(ApiError::bad_request("invalid analysis window or schedule"));
        }
        if self.thread_ids.len() > 10
            || self
                .thread_ids
                .iter()
                .enumerate()
                .any(|(i, id)| id.trim().is_empty() || self.thread_ids[..i].contains(id))
        {
            return Err(ApiError::bad_request("invalid conversation selection"));
        }
        if self.panels.len() > 10
            || self.panels.iter().enumerate().any(|(i, panel)| {
                Uuid::parse_str(&panel.id).map_or(true, |id| id.get_version_num() != 4)
                    || panel.name.trim().is_empty()
                    || panel.rule.trim().is_empty()
                    || exceeds(&panel.thread_id, 8192)
                    || exceeds(&panel.name, 24)
                    || exceeds(&panel.rule, 500)
                    || self.panels[..i].iter().any(|prior| prior.id == panel.id)
            })
        {
            return Err(ApiError::bad_request("invalid analysis panels"));
        }
        Ok(())
    }

    fn remaining(&self, used: i64) -> Result<i64, &'static str> {
        if used >= self.limit {
            Err("budget_exhausted")
        } else {
            Ok(self.limit - used)
        }
    }

    fn rule(&self, panel_id: &str) -> Result<&str, ApiError> {
        if panel_id.is_empty() {
            return Ok("");
        }
        self.panels
            .iter()
            .find(|panel| panel.id == panel_id)
            .map(|panel| panel.rule.as_str())
            .ok_or_else(|| ApiError::bad_request("unknown analysis panel"))
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Status {
    Pending,
    Replied,
    Done,
    Ignored,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Insight {
    id: String,
    panel_id: String,
    source: Source,
    title: String,
    detail: String,
    suggestion: String,
    important: bool,
    todo: bool,
    status: Status,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    at: i64,
    #[serde(default)]
    model: String,
    #[serde(default)]
    latest_source_at: i64,
    messages: usize,
    found: usize,
    tokens: i64,
    error: String,
    panel_id: String,
}

#[derive(Serialize)]
struct State {
    #[serde(flatten)]
    snapshot: store::Snapshot,
    model: String,
    cloud: bool,
    available: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnalyzeRequest {
    messages: Vec<Source>,
    panel_id: String,
    #[serde(default)]
    cloud_model: String,
    #[serde(default)]
    scheduled: bool,
}

impl AnalyzeRequest {
    // Stale tabs and pre-upgrade timers must never silently send text to a new provider.
    fn check_route(&self, settings: &Settings, cloud: bool) -> Result<(), ApiError> {
        let expected = if cloud { model::MAGPIE_MODEL } else { "" };
        if self.cloud_model != expected {
            return Err(ApiError::bad_request(
                "The model changed. Refresh Assistant before analyzing.",
            ));
        }
        if self.scheduled
            && (settings.interval == 0
                || settings.schedule_model != expected
                || !self.panel_id.is_empty())
        {
            return Err(ApiError::bad_request(
                "Review the analysis schedule in Tasks.",
            ));
        }
        Ok(())
    }

    fn prepare(&mut self, settings: &Settings) -> Result<(), ApiError> {
        if self.messages.is_empty() || self.messages.len() > 30 {
            return Err(ApiError::bad_request("expected 1 to 30 messages"));
        }
        let pinned = settings
            .panels
            .iter()
            .find(|p| p.id == self.panel_id)
            .map(|p| p.thread_id.as_str())
            .unwrap_or_default();
        if self.messages.iter().any(|message| {
            message.message_id.trim().is_empty()
                || (!pinned.is_empty() && pinned != message.thread_id)
                || message.text.trim().is_empty()
                || message.at < 0
                || message.at > 8_640_000_000_000_000
                || exceeds(&message.chat, 512)
                || exceeds(&message.sender, 512)
                || !settings.thread_ids.contains(&message.thread_id)
        }) {
            return Err(ApiError::bad_request(
                "messages must come from selected conversations",
            ));
        }
        for message in &mut self.messages {
            if let Some((end, _)) = message.text.char_indices().nth(500) {
                message.text.truncate(end);
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct StatusRequest {
    id: String,
    status: Status,
}

fn exceeds(text: &str, max: usize) -> bool {
    text.chars().nth(max).is_some()
}

async fn respond(db: &DbPool, scope: Scope) -> Result<Json<State>, ApiError> {
    let day = Zoned::now().date().to_string();
    let snapshot = db
        .run(move |conn| store::snapshot(conn, &scope, &day))
        .await?;
    let mut snapshot = snapshot;
    let cloud = model::via_magpie();
    if snapshot.settings.schedule_model != if cloud { model::MAGPIE_MODEL } else { "" } {
        snapshot.settings.interval = 0;
        snapshot.settings.schedule_model.clear();
    }
    Ok(Json(State {
        snapshot,
        cloud,
        model: model::name(),
        available: model::available().await,
    }))
}

async fn get_state(
    AxumState(ctx): AxumState<InboxContext>,
    Query(scope): Query<Scope>,
) -> Result<Json<State>, ApiError> {
    respond(&ctx.db, scope.normalized()?).await
}

async fn save_settings(
    AxumState(ctx): AxumState<InboxContext>,
    Query(scope): Query<Scope>,
    Json(settings): Json<Settings>,
) -> Result<Json<State>, ApiError> {
    let scope = scope.normalized()?;
    settings.validate()?;
    let _guard = ctx.lock_scope(&scope).await;
    let key = scope.clone();
    ctx.db
        .run(move |conn| store::save_settings(conn, &key, &settings))
        .await?;
    respond(&ctx.db, scope).await
}

async fn analyze(
    AxumState(ctx): AxumState<InboxContext>,
    Query(scope): Query<Scope>,
    Json(mut request): Json<AnalyzeRequest>,
) -> Result<Json<State>, ApiError> {
    let scope = scope.normalized()?;
    let _guard = ctx.lock_scope(&scope).await;
    let day = Zoned::now().date().to_string();
    let key = scope.clone();
    let usage_day = day.clone();
    let (settings, used) = ctx
        .db
        .run(move |conn| {
            Ok((
                store::settings(conn, &key)?,
                store::used(conn, &key, &usage_day)?,
            ))
        })
        .await?;
    request.check_route(&settings, model::via_magpie())?;
    request.prepare(&settings)?;
    let rule = settings.rule(&request.panel_id)?;
    let outcome = match settings.remaining(used) {
        Ok(remaining) => model::analyze(&request.messages, &settings.memory, rule, remaining).await,
        Err(error) => Err(error.into()),
    };
    let at = Zoned::now().timestamp().as_millisecond();
    let key = scope.clone();
    ctx.db
        .run(move |conn| store::finish_analysis(conn, &key, &day, at, request, outcome))
        .await?;
    respond(&ctx.db, scope).await
}

async fn set_status(
    AxumState(ctx): AxumState<InboxContext>,
    Query(scope): Query<Scope>,
    Json(request): Json<StatusRequest>,
) -> Result<Json<State>, ApiError> {
    let scope = scope.normalized()?;
    let _guard = ctx.lock_scope(&scope).await;
    let key = scope.clone();
    ctx.db
        .run(move |conn| store::set_status(conn, &key, request))
        .await?;
    respond(&ctx.db, scope).await
}

async fn clear_data(
    AxumState(ctx): AxumState<InboxContext>,
    Query(scope): Query<Scope>,
) -> Result<Json<State>, ApiError> {
    let scope = scope.normalized()?;
    let _guard = ctx.lock_scope(&scope).await;
    let key = scope.clone();
    ctx.db
        .run(move |conn| store::clear_data(conn, &key))
        .await?;
    respond(&ctx.db, scope).await
}
