use super::{model::Finding, store, *};
use crate::{apps::test_support::send, build_router};
use axum::http::{Method, StatusCode};

const DAY: &str = "2026-12-01";
const NEXT_DAY: &str = "2026-12-02";
const PANEL_ID: &str = "785c214c-dc4f-4859-a0bd-e6d496b4bc80";

fn scope(server: &str, account: &str) -> Scope {
    Scope {
        server_id: server.into(),
        account_id: account.into(),
    }
}

fn source(thread_id: &str, message_id: &str, at: i64) -> Source {
    Source {
        thread_id: thread_id.into(),
        message_id: message_id.into(),
        server_id: "original-message-id".into(),
        sender: "Alice".into(),
        chat: "Project".into(),
        text: "Please prepare the slides.".into(),
        at,
        is_self: false,
    }
}

fn request(panel_id: &str, messages: Vec<Source>) -> AnalyzeRequest {
    AnalyzeRequest {
        panel_id: panel_id.into(),
        scheduled: false,
        cloud_model: String::new(),
        messages,
    }
}

fn panel() -> Panel {
    Panel {
        id: PANEL_ID.into(),
        name: "Project".into(),
        rule: "Find assignments".into(),
        thread_id: "project".into(),
    }
}

fn selected_settings() -> Settings {
    Settings {
        limit: 1_000,
        memory: "Prefer short responses.".into(),
        panels: vec![panel()],
        thread_ids: vec!["project".into()],
        hours: 6,
        interval: 15,
        schedule_model: String::new(),
    }
}

#[test]
fn local_tabs_and_old_timers_cannot_opt_into_remote_inference() {
    let mut settings = selected_settings();
    let mut call = request("", vec![source("project", "1", 42)]);
    assert!(call.check_route(&settings, false).is_ok());
    assert!(call.check_route(&settings, true).is_err());
    call.cloud_model = model::MAGPIE_MODEL.into();
    assert!(call.check_route(&settings, true).is_ok());
    call.scheduled = true;
    assert!(call.check_route(&settings, true).is_err());
    settings.schedule_model = model::MAGPIE_MODEL.into();
    assert!(call.check_route(&settings, true).is_ok());
    settings.interval = 0;
    assert!(call.check_route(&settings, true).is_err());
}

fn analysis(messages: usize, findings: usize, tokens: i64) -> model::Analysis {
    model::Analysis {
        messages,
        tokens,
        findings: (0..findings)
            .map(|index| Finding {
                index,
                title: "Prepare slides".into(),
                detail: String::new(),
                suggestion: "Confirm the deadline".into(),
                important: true,
                todo: true,
            })
            .collect(),
    }
}

fn migrate(db: &DbPool) {
    db.apply_migrations("inbox", store::MIGRATIONS).unwrap();
}

#[tokio::test]
async fn inbox_is_registered_and_requires_an_account_scope() {
    let app = build_router(DbPool::open_in_memory().unwrap(), None, None).unwrap();
    let (status, manifests) = send(&app, Method::GET, "/v1/apps", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(manifests["apps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|app| app["id"] == "inbox"));

    let (status, _) = send(
        &app,
        Method::GET,
        "/v1/apps/inbox/state?accountId=%20",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn settings_clear_and_budget_are_durable_and_isolated_by_server_and_account() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("apps.sqlite");
    let db = DbPool::open(&path).unwrap();
    migrate(&db);
    db.run(|conn| {
        let own = scope("server", "account");
        let other_account = scope("server", "other");
        let other_server = scope("other", "account");
        let selected = selected_settings();
        store::save_settings(conn, &own, &selected)?;
        for (scope, tokens) in [(&own, 1_000), (&other_account, 10), (&other_server, 20)] {
            store::finish_analysis(
                conn,
                scope,
                DAY,
                100,
                request("", vec![source("project", "1", 99)]),
                Ok(analysis(1, 1, tokens)),
            )?;
        }

        let before_clear = store::snapshot(conn, &own, DAY)?;
        let id = before_clear.items[0].id.clone();
        for foreign in [&other_account, &other_server] {
            assert_eq!(store::settings(conn, foreign)?, Settings::default());
            assert!(matches!(
                store::set_status(
                    conn,
                    foreign,
                    StatusRequest {
                        id: id.clone(),
                        status: Status::Ignored,
                    }
                ),
                Err(ApiError::NotFound(_))
            ));
        }
        assert_eq!(
            selected.remaining(before_clear.used),
            Err("budget_exhausted")
        );
        store::clear_data(conn, &own)
    })
    .await
    .unwrap();
    drop(db);

    let reopened = DbPool::open(&path).unwrap();
    migrate(&reopened);
    reopened
        .run(|conn| {
            let own = store::snapshot(conn, &scope("server", "account"), DAY)?;
            assert_eq!(own.settings, selected_settings());
            assert!(own.items.is_empty() && own.runs.is_empty());
            assert_eq!(own.settings.remaining(own.used), Err("budget_exhausted"));
            let next = store::used(conn, &scope("server", "account"), NEXT_DAY)?;
            assert_eq!(own.settings.remaining(next), Ok(1_000));
            for (server, account, tokens) in [("server", "other", 10), ("other", "account", 20)] {
                let foreign = store::snapshot(conn, &scope(server, account), DAY)?;
                assert_eq!(foreign.used, tokens);
                assert_eq!(foreign.items[0].status, Status::Pending);
                assert_eq!(foreign.runs[0].tokens, tokens);
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn duplicate_findings_keep_the_original_id_and_status_but_panels_and_threads_are_distinct() {
    let db = DbPool::open_in_memory().unwrap();
    migrate(&db);
    db.run(|conn| {
        let scope = scope("server", "account");
        let source_id = "9007199254740993";
        let project = source("project", source_id, 10);
        store::finish_analysis(
            conn,
            &scope,
            DAY,
            11,
            request("", vec![project.clone()]),
            Ok(analysis(1, 1, 100)),
        )?;
        let original = store::snapshot(conn, &scope, DAY)?.items.remove(0);
        store::set_status(
            conn,
            &scope,
            StatusRequest {
                id: original.id.clone(),
                status: Status::Done,
            },
        )?;
        store::finish_analysis(
            conn,
            &scope,
            DAY,
            12,
            request(
                "",
                vec![
                    project.clone(),
                    source("team", source_id, 11),
                    source("project", "outside-model-window", 1),
                ],
            ),
            Ok(analysis(2, 2, 200)),
        )?;
        store::finish_analysis(
            conn,
            &scope,
            DAY,
            13,
            request(PANEL_ID, vec![project]),
            Ok(analysis(1, 1, 150)),
        )?;

        let state = store::snapshot(conn, &scope, DAY)?;
        assert_eq!(state.items.len(), 3);
        assert_eq!(state.items[0].source.thread_id, "team");
        assert!(state
            .items
            .iter()
            .any(|item| item.panel_id == PANEL_ID && item.status == Status::Pending));
        let kept = state
            .items
            .iter()
            .find(|item| item.id == original.id)
            .unwrap();
        assert_eq!(kept.status, Status::Done);
        assert_eq!(kept.source.message_id, source_id);
        assert_eq!(state.runs[1].messages, 2);
        assert_eq!(state.runs[1].latest_source_at, 11);
        assert_eq!(state.runs[1].found, 1);
        assert_eq!(state.used, 450);
        store::save_settings(conn, &scope, &Settings::default())?;
        let remaining = store::snapshot(conn, &scope, DAY)?;
        assert_eq!(remaining.items.len(), 2);
        assert!(remaining.items.iter().all(|item| item.panel_id.is_empty()));
        assert_eq!(remaining.used, 450);
        Ok(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn recent_state_is_bounded_and_failed_runs_dont_refund_prior_usage() {
    let db = DbPool::open_in_memory().unwrap();
    migrate(&db);
    db.run(|conn| {
        let scope = scope("server", "account");
        let settings = selected_settings();
        store::save_settings(conn, &scope, &settings)?;
        for run in 0..51 {
            let messages = (run * 6..run * 6 + 6)
                .map(|at| source("project", &at.to_string(), at))
                .collect();
            store::finish_analysis(
                conn,
                &scope,
                DAY,
                run,
                request("", messages),
                Ok(analysis(6, 6, 20)),
            )?;
        }
        let used = store::used(conn, &scope, DAY)?;
        let failure = settings.remaining(used).unwrap_err();
        store::finish_analysis(
            conn,
            &scope,
            DAY,
            51,
            request("", vec![source("project", "999", 999)]),
            Err(failure.into()),
        )?;

        let state = store::snapshot(conn, &scope, DAY)?;
        assert_eq!(state.used, 1_020);
        assert_eq!(state.items.len(), 300);
        assert_eq!(state.items[0].source.at, 305);
        assert_eq!(state.items[299].source.at, 6);
        assert_eq!(state.runs.len(), 50);
        assert_eq!(state.runs[0].error, "budget_exhausted");
        assert_eq!(state.runs[0].tokens, 0);
        assert_eq!(state.runs[49].at, 2);
        store::finish_analysis(
            conn,
            &scope,
            DAY,
            52,
            request("", vec![source("project", "1000", 1000)]),
            Err(model::AnalysisFailure {
                code: "invalid_output",
                tokens: 321,
                messages: 1,
            }),
        )?;
        let after_error = store::snapshot(conn, &scope, DAY)?;
        assert_eq!(after_error.used, 1341);
        assert_eq!(after_error.runs[0].tokens, 321);
        assert_eq!(after_error.runs[0].error, "invalid_output");
        Ok(())
    })
    .await
    .unwrap();
}

#[test]
fn validation_requires_saved_selections_and_truncates_unicode_excerpts() {
    let mut settings = selected_settings();
    let mut message = source("project", "1", 0);
    message.text = "例".repeat(501);
    let mut analyze = request(PANEL_ID, vec![message.clone()]);
    analyze.prepare(&settings).unwrap();
    assert_eq!(analyze.messages[0].text, "例".repeat(500));
    assert_eq!(settings.rule(PANEL_ID).unwrap(), "Find assignments");
    settings.thread_ids.push("other".into());
    assert!(request(PANEL_ID, vec![source("other", "1", 1)])
        .prepare(&settings)
        .is_err());
    assert!(request("", vec![source("other", "1", 1)])
        .prepare(&settings)
        .is_ok());
    assert!(settings.rule("unknown").is_err());
    assert!(request("", vec![message.clone(); 31])
        .prepare(&settings)
        .is_err());

    settings.thread_ids.clear();
    assert!(settings.validate().is_err());
    settings.interval = 0;
    settings.validate().unwrap();
    assert!(request("", vec![message]).prepare(&settings).is_err());
    settings.memory = "例".repeat(1_001);
    assert!(settings.validate().is_err());
}
