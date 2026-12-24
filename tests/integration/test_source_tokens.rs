use crate::common;

use axum::{
    body::Body, extract::State, http::Request, response::IntoResponse, routing::post, Router,
};
use common::TestEnv;
use lekton::app::AppState;
use lekton::auth::authorization::{Grant, Role, Scope};
use lekton::db::audit_repository::{
    AuditDetails, AuditFilter, AuditKind, AuditRecord, Outcome, SourceOperation,
};
use lekton::server::source_tokens::*;
use leptos::{prelude::provide_context, server_fn::ServerFn};
use serde_json::{json, Value};

async fn server_fn(State(state): State<AppState>, request: Request<Body>) -> impl IntoResponse {
    leptos_axum::handle_server_fns_with_context(move || provide_context(state.clone()), request)
        .await
}

fn server(state: AppState) -> axum_test::TestServer {
    axum_test::TestServer::new(
        Router::new()
            .route("/api/v1/ingest", post(lekton::api::ingest::ingest_handler))
            .route("/api/v1/sync", post(lekton::api::sync::sync_handler))
            .route(
                "/api/v1/releases/finalize",
                post(lekton::api::releases::finalize_release_handler),
            )
            .route(
                "/api/v1/releases/promote",
                post(lekton::api::releases::promote_release_handler),
            )
            .route(
                "/api/v1/deliveries/last-sync",
                post(lekton::api::deliveries::last_sync_handler),
            )
            .route(
                "/api/v1/deliveries/complete",
                post(lekton::api::deliveries::complete_deliveries_handler),
            )
            .route(
                "/api/v1/admin/service-tokens",
                post(lekton::api::admin::create_service_token_handler),
            )
            .route(GetSourceTokens::PATH, post(server_fn))
            .route(AddSourceToken::PATH, post(server_fn))
            .route(RemoveSourceToken::PATH, post(server_fn))
            .with_state(state),
    )
}

async fn start() -> (TestEnv, AppState) {
    let env = TestEnv::start().await;
    lekton::db::migrations::build_plan()
        .run(env.db.clone())
        .await
        .unwrap();
    let mut state = env.app_state.clone();
    state.features.sources = true;
    state.features.doc_versioning = true;
    (env, state)
}

/// Create a writable token and return its ID and raw value.
async fn token(env: &TestEnv, name: &str, scopes: &[&str]) -> (String, String) {
    let scopes = scopes.iter().map(|s| s.to_string()).collect();
    let raw = env.create_service_token(name, scopes, true).await;
    let stored = env.service_token_repo.find_by_name(name).await.unwrap();
    (stored.unwrap().id, raw)
}

fn page(token: &str, source: &str, slug: &str) -> Value {
    json!({
        "service_token": token, "source_id": source, "slug": slug,
        "source_path": format!("{slug}.md"), "title": slug, "content": format!("# {slug}"),
        "access_level": "public", "service_owner": "team",
    })
}

async fn ingest(app: &axum_test::TestServer, body: Value) -> u16 {
    let response = app.post("/api/v1/ingest").json(&body).await;
    response.status_code().as_u16()
}

fn sync(token: &str, source: &str, slugs: &[&str]) -> Value {
    let documents: Vec<_> = slugs
        .iter()
        .map(|s| json!({"slug": s, "source_path": format!("{s}.md"), "content_hash": "sha256:x"}))
        .collect();
    json!({"service_token": token, "source_id": source, "documents": documents})
}

async fn events(env: &TestEnv, kind: AuditKind) -> Vec<AuditRecord> {
    let filter = AuditFilter {
        kind: Some(kind),
        ..Default::default()
    };
    let audit = &env.app_state.audit_repo;
    audit.history(filter, None).await.unwrap().events
}

#[tokio::test]
async fn a_source_belongs_to_the_first_token_that_publishes_it() {
    let (env, state) = start().await;
    let bindings = state.source_token_repo.clone();
    let app = server(state);
    let (first, first_raw) = token(&env, "first", &["team/*"]).await;
    let (second, second_raw) = token(&env, "second", &["team/*"]).await;

    // Neither a sync that only plans uploads nor a failed import binds.
    app.post("/api/v1/sync")
        .json(&sync(&first_raw, "docs", &["team/a"]))
        .await
        .assert_status_ok();
    let mut invalid = page(&first_raw, "docs", "team/a");
    invalid["access_level"] = "nonexistent".into();
    assert_eq!(ingest(&app, invalid).await, 400);
    assert!(bindings.find("docs").await.unwrap().is_empty());

    assert_eq!(ingest(&app, page(&first_raw, "docs", "team/a")).await, 200);
    assert_eq!(bindings.find("docs").await.unwrap(), [first.clone()]);
    assert_eq!(ingest(&app, page(&first_raw, "docs", "team/b")).await, 200);

    // Every other token is refused everywhere, including the shared one.
    for raw in [second_raw.as_str(), "test-token"] {
        let refused = app
            .post("/api/v1/ingest")
            .json(&page(raw, "docs", "team/c"))
            .await;
        refused.assert_status_forbidden();
        assert!(refused
            .text()
            .contains("published by another service token"));
        for dry_run in [true, false] {
            let mut body = sync(raw, "docs", &["team/a"]);
            body["dry_run"] = dry_run.into();
            body["archive_missing"] = true.into();
            let refused = app.post("/api/v1/sync").json(&body).await;
            refused.assert_status_forbidden();
        }
        for path in [
            "/api/v1/releases/finalize",
            "/api/v1/releases/promote",
            "/api/v1/deliveries/last-sync",
            "/api/v1/deliveries/complete",
        ] {
            app.post(path)
                .json(&json!({"service_token": raw, "source_id": "docs", "release": "1.0"}))
                .await
                .assert_status_forbidden();
        }
    }
    let published = env.repo.find_all_by_source_id("docs").await.unwrap();
    assert_eq!(published.len(), 2, "nothing was added or archived");
    // The token still publishes other sources.
    assert_eq!(ingest(&app, page(&second_raw, "more", "team/d")).await, 200);

    let bound: Vec<_> = events(&env, AuditKind::Source).await;
    let docs = |e: &&AuditRecord| {
        matches!(&e.details, AuditDetails::Source {
            operation: SourceOperation::AddToken, source_id: Some(source), token_id: Some(token),
        } if source == "docs" && *token == first)
    };
    let docs: Vec<_> = bound.iter().filter(docs).collect();
    assert_eq!(docs.len(), 2, "one intent and one outcome");
    assert_eq!(docs[0].outcome, Outcome::Applied);
    assert_eq!(docs[0].actor_id, first);
    let denied = events(&env, AuditKind::Publication).await;
    let denied: Vec<_> = denied
        .iter()
        .filter(|e| e.outcome == Outcome::Denied)
        .collect();
    assert_eq!(denied.len(), 8);
    use lekton::db::audit_repository::PublicationOperation::*;
    for actor in [second.as_str(), "legacy"] {
        for operation in [Ingest, Sync, FinalizeRelease, PromoteRelease] {
            assert!(denied.iter().any(|e| e.actor_id == actor && matches!(
                &e.details, AuditDetails::Publication { publication }
                if publication.operation == operation && publication.source_id.as_deref() == Some("docs")
            )));
        }
    }
}

#[tokio::test]
async fn existing_sources_bind_only_to_a_token_covering_them() {
    let (env, state) = start().await;
    let bindings = state.source_token_repo.clone();
    let app = server(state);
    // The shared token publishes unbound sources without taking them.
    for slug in ["team/a", "guides/b"] {
        assert_eq!(ingest(&app, page("test-token", "docs", slug)).await, 200);
    }
    assert!(bindings.find("docs").await.unwrap().is_empty());

    // Publishing a part keeps working, and does not lock out the rest.
    let (_, partial) = token(&env, "partial", &["team/*"]).await;
    assert_eq!(ingest(&app, page(&partial, "docs", "team/a")).await, 200);
    assert!(bindings.find("docs").await.unwrap().is_empty());

    // A sync is enough for pages that did not change, but not a preview or
    // an empty list.
    let (full_id, full) = token(&env, "full", &["team/*", "guides/*"]).await;
    let mut body = sync(&full, "docs", &["team/a", "guides/b"]);
    body["dry_run"] = true.into();
    app.post("/api/v1/sync").json(&body).await;
    app.post("/api/v1/sync")
        .json(&sync(&full, "docs", &[]))
        .await
        .assert_status_ok();
    assert!(bindings.find("docs").await.unwrap().is_empty());
    body["dry_run"] = false.into();
    app.post("/api/v1/sync")
        .json(&body)
        .await
        .assert_status_ok();
    assert_eq!(bindings.find("docs").await.unwrap(), [full_id.clone()]);
    assert_eq!(ingest(&app, page(&partial, "docs", "team/a")).await, 403);

    // Rotation: once the old token is off, its replacement takes over.
    let (new_id, new) = token(&env, "rotated", &["team/*", "guides/*"]).await;
    assert_eq!(ingest(&app, page(&new, "docs", "team/a")).await, 403);
    env.service_token_repo.deactivate(&full_id).await.unwrap();
    assert_eq!(ingest(&app, page(&new, "docs", "team/a")).await, 200);
    assert_eq!(bindings.find("docs").await.unwrap(), [new_id]);

    // Concurrent first publications bind one token only.
    let claims = futures::future::join_all((0..8).map(|i| {
        let bindings = bindings.clone();
        async move { bindings.claim("race", &[], &format!("t{i}")).await.unwrap() }
    }))
    .await;
    assert_eq!(claims.iter().filter(|won| **won).count(), 1);
    assert_eq!(bindings.find("race").await.unwrap().len(), 1);
}

#[tokio::test]
async fn without_the_source_registry_nothing_is_bound_or_refused() {
    let (env, mut state) = start().await;
    let bindings = state.source_token_repo.clone();
    state.features.sources = false;
    let app = server(state);
    let (_, first) = token(&env, "first", &["team/*"]).await;
    let (_, second) = token(&env, "second", &["team/*"]).await;
    for raw in [first, second] {
        assert_eq!(ingest(&app, page(&raw, "docs", "team/a")).await, 200);
    }
    assert!(bindings.find("docs").await.unwrap().is_empty());
}

#[tokio::test]
async fn queued_imports_bind_and_recheck_the_source() {
    use lekton::db::ingest_job_repository::MongoIngestJobRepository;
    use std::sync::Arc;

    let (env, mut state) = start().await;
    let bindings = state.source_token_repo.clone();
    let queue = Arc::new(lekton::jobs::ingest::IngestQueue {
        repository: Arc::new(MongoIngestJobRepository::new(&env.db)),
        config: lekton::config::IngestConfig {
            wait_seconds: 1,
            poll_interval_ms: 10,
            ..Default::default()
        },
    });
    state.ingest_queue = Some(queue.clone());
    let app = server(state.clone());
    let (first, first_raw) = token(&env, "first", &["team/*"]).await;
    let (_, second_raw) = token(&env, "second", &["team/*"]).await;

    // Both are accepted while the source is free and no worker runs; only the
    // first in the queue may publish.
    assert_eq!(ingest(&app, page(&first_raw, "docs", "team/a")).await, 409);
    let late = page(&second_raw, "docs", "team/b");
    assert_eq!(ingest(&app, late.clone()).await, 409);
    let worker = tokio::spawn(queue.run(state));
    for _ in 0..200 {
        let pending = env
            .db
            .collection::<mongodb::bson::Document>("ingest_jobs")
            .count_documents(mongodb::bson::doc! {"active": true})
            .await
            .unwrap();
        if pending == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(bindings.find("docs").await.unwrap(), [first]);
    assert!(env.repo.find_by_slug("team/a").await.unwrap().is_some());
    assert!(env.repo.find_by_slug("team/b").await.unwrap().is_none());
    assert_eq!(ingest(&app, late).await, 403);
    worker.abort();
}

#[tokio::test]
async fn source_maintainers_add_and_remove_tokens() {
    let (env, state) = start().await;
    let bindings = state.source_token_repo.clone();
    let app = server(state);
    let owner = env.create_test_user("owner", "owner@test.com", false).await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let owner = env.auth_cookie(&owner);
    let admin = env.auth_cookie(&admin);
    let roles = &env.app_state.role_repo;
    let maintain = Grant {
        role: Role::SourceMaintainer,
        scope: Scope::Source("docs".into()),
        expires_at: None,
    };
    let (first, first_raw) = token(&env, "first", &["team/*"]).await;
    let (second, second_raw) = token(&env, "second", &["team/*"]).await;
    let (elsewhere, elsewhere_raw) = token(&env, "elsewhere", &["other/*"]).await;
    env.create_service_token("reader", vec!["team/*".into()], false)
        .await;
    ingest(&app, page(&first_raw, "docs", "team/a")).await;
    ingest(&app, page(&elsewhere_raw, "foreign", "other/a")).await;

    let get = |cookie: &axum_extra::extract::cookie::Cookie<'static>, id: &str| {
        app.post(GetSourceTokens::PATH)
            .add_cookie(cookie.clone())
            .form(&GetSourceTokens { id: id.into() })
    };
    let add = |cookie: &axum_extra::extract::cookie::Cookie<'static>, id: &str, token: &str| {
        app.post(AddSourceToken::PATH)
            .add_cookie(cookie.clone())
            .form(&AddSourceToken {
                id: id.into(),
                token_id: token.into(),
            })
    };
    let remove = |token: &str| {
        app.post(RemoveSourceToken::PATH)
            .add_cookie(owner.clone())
            .form(&RemoveSourceToken {
                id: "docs".into(),
                token_id: token.into(),
            })
    };
    assert!(!get(&owner, "docs").await.status_code().is_success());
    assert!(!add(&owner, "docs", &second)
        .await
        .status_code()
        .is_success());
    assert!(roles
        .replace_for_user("owner", 0, vec![maintain])
        .await
        .unwrap());

    // Only tokens able to write these pages are offered, and never scopes.
    let choices = get(&owner, "docs").await;
    assert!(!choices.text().contains("team/"));
    let choices = choices.json::<SourceTokenChoices>();
    assert_eq!(choices.bound.len(), 1);
    assert_eq!(choices.bound[0].name, "first");
    let names: Vec<_> = choices.available.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["second"]);
    assert!(!get(&owner, "foreign").await.status_code().is_success());
    for (source, token) in [
        ("docs", elsewhere.as_str()),
        ("docs", "unknown"),
        ("foreign", &second),
    ] {
        let response = add(&owner, source, token).await;
        assert!(!response.status_code().is_success(), "{source} {token}");
    }

    // Both publish during a handover, then only the new one.
    add(&owner, "docs", &second).await.assert_status_ok();
    for raw in [&first_raw, &second_raw] {
        assert_eq!(ingest(&app, page(raw, "docs", "team/a")).await, 200);
    }
    remove(&first).await.assert_status_ok();
    assert!(!remove(&first).await.status_code().is_success());
    assert_eq!(ingest(&app, page(&first_raw, "docs", "team/a")).await, 403);
    assert_eq!(bindings.find("docs").await.unwrap(), [second.clone()]);

    // A Super Admin may prepare a source before its first import.
    add(&admin, "future", &elsewhere).await.assert_status_ok();
    assert_eq!(
        ingest(&app, page(&first_raw, "future", "team/z")).await,
        403
    );

    let history = events(&env, AuditKind::Source).await;
    let removed = history.iter().find(|e| {
        e.outcome == Outcome::Applied
            && matches!(&e.details, AuditDetails::Source {
                operation: SourceOperation::RemoveToken, token_id: Some(id), ..
            } if *id == first)
    });
    assert_eq!(removed.unwrap().actor_id, "owner");
    assert!(!serde_json::to_string(&history)
        .unwrap()
        .contains("unknown\""));
}

#[tokio::test]
async fn new_tokens_may_overlap_but_never_cover_everything() {
    let (env, state) = start().await;
    let app = server(state.clone());
    let mut without_registry = state;
    without_registry.features.sources = false;
    let without_registry = server(without_registry);
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let admin = env.auth_cookie(&admin);
    let create = |app: &axum_test::TestServer, name: &str, scope: &str| {
        app.post("/api/v1/admin/service-tokens")
            .add_cookie(admin.clone())
            .json(&json!({"name": name, "allowed_scopes": ["guides/*", scope], "can_write": true}))
    };

    for (i, scope) in ["*", "/*", "**", "*/docs", "", " /docs"].iter().enumerate() {
        for app in [&app, &without_registry] {
            let refused = create(app, &format!("wide-{i}"), scope).await;
            refused.assert_status_bad_request();
            assert!(refused.text().contains("first level"), "{scope}");
        }
    }

    create(&app, "first", "docs/*")
        .await
        .assert_status_success();
    create(&app, "second", "docs/*")
        .await
        .assert_status_success();
    create(&app, "exact", "docs").await.assert_status_success();
    let refused = create(&without_registry, "third", "docs/*").await;
    refused.assert_status_bad_request();
    assert!(refused.text().contains("overlap"));
}

#[tokio::test]
async fn without_a_shared_token_only_scoped_tokens_publish() {
    let (env, mut state) = start().await;
    state.service_token = None;
    let server = server(state);
    let (_, scoped) = token(&env, "docs", &["docs/*"]).await;

    for raw in ["", "test-token", "dev-token"] {
        let publish = server
            .post("/api/v1/ingest")
            .json(&page(raw, "repo", "docs/a"))
            .await;
        publish.assert_status_unauthorized();
        let sync = server
            .post("/api/v1/sync")
            .json(&json!({"service_token": raw, "source_id": "repo", "documents": [], "archive_missing": true}))
            .await;
        sync.assert_status_unauthorized();
    }
    server
        .post("/api/v1/ingest")
        .json(&page(&scoped, "repo", "docs/a"))
        .await
        .assert_status_ok();
}
