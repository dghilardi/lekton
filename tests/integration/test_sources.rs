use crate::common;

use axum::{
    body::Body, extract::State, http::Request, response::IntoResponse, routing::post, Router,
};
use lekton::app::AppState;
use lekton::auth::authorization::{Grant, Role, Scope};
use lekton::db::audit_repository::{AuditFilter, AuditKind, Outcome};
use lekton::server::sources::*;
use leptos::{prelude::provide_context, server_fn::ServerFn};
use mongodb::bson::{doc, Document};

async fn server_fn(State(state): State<AppState>, request: Request<Body>) -> impl IntoResponse {
    leptos_axum::handle_server_fns_with_context(move || provide_context(state.clone()), request)
        .await
}

fn server(state: AppState) -> axum_test::TestServer {
    axum_test::TestServer::new(
        Router::new()
            .route(ListSources::PATH, post(server_fn))
            .route(SaveSource::PATH, post(server_fn))
            .route(SaveSourceDetails::PATH, post(server_fn))
            .route(DeleteSource::PATH, post(server_fn))
            .with_state(state),
    )
}

// Leptos uses indexed form fields for nested maintainers.
fn details(id: &str) -> Vec<(&str, &str)> {
    vec![
        ("id", id),
        ("display_name", "  Platform docs  "),
        ("description", "$repo_url"),
        ("maintainers[0][name]", "$$ROOT"),
        ("maintainers[0][email]", "team@example.org"),
    ]
}

#[tokio::test]
async fn web_checks_current_access_and_preserves_privileged_settings() {
    let env = common::TestEnv::start().await;
    let owner = env
        .create_test_user("owner", "owner@example.org", false)
        .await;
    let admin = env
        .create_test_user("admin", "admin@example.org", true)
        .await;
    let cookie = env.auth_cookie(&owner);
    let root = env.auth_cookie(&admin);
    let mut state = env.app_state.clone();
    state.features.sources = false;
    let disabled = server(state.clone());
    state.features.sources = true;
    let app = server(state);
    let full = [
        ("id", "api"),
        ("review_enabled", "true"),
        ("repo_url", "https://example.org/repo"),
        ("mainline_branch", "stable"),
        ("maintainers[0][lekton_user_id]", "admin"),
    ];
    let delete = DeleteSource { id: "api".into() };
    env.db
        .collection::<Document>("documents")
        .insert_many([
            doc! {"source_id":"api","slug":"one"},
            doc! {"source_id":"outside","slug":"two"},
        ])
        .await
        .unwrap();
    let list = || {
        app.post(ListSources::PATH)
            .add_cookie(cookie.clone())
            .form(&ListSources {})
    };
    let save = |body: Vec<(&str, &str)>| {
        app.post(SaveSourceDetails::PATH)
            .add_cookie(cookie.clone())
            .form(&body)
    };
    assert!(!disabled
        .post(ListSources::PATH)
        .add_cookie(root.clone())
        .form(&ListSources {})
        .await
        .status_code()
        .is_success());
    assert!(!disabled
        .post(SaveSource::PATH)
        .add_cookie(root.clone())
        .form(&full)
        .await
        .status_code()
        .is_success());
    assert!(!list().await.status_code().is_success());
    let roles = &env.app_state.role_repo;
    let grant = |scope| Grant {
        role: Role::SourceMaintainer,
        scope,
        expires_at: None,
    };
    assert!(roles
        .replace_for_user("owner", 0, vec![grant(Scope::Source("api".into()))])
        .await
        .unwrap());
    let rows = list().await.json::<Vec<SourceInfo>>();
    assert_eq!(rows.len(), 1);
    assert!(!rows[0].has_metadata);
    for id in ["outside", "api ", "API", "*"] {
        assert!(!save(details(id)).await.status_code().is_success());
    }
    save(details("api")).await.assert_status_ok();
    let repo = &env.document_source_repo;
    let created = repo.find_by_id("api").await.unwrap().unwrap();
    assert!(!created.review_enabled);
    assert!(created.repo_url.is_none());
    // Simulate administrator edits after the delegate opened the form.
    app.post(SaveSource::PATH)
        .add_cookie(root.clone())
        .form(&full)
        .await
        .assert_status_ok();
    let mut forged = details("api");
    forged.push(("maintainers[0][lekton_user_id]", "owner"));
    assert!(!save(forged).await.status_code().is_success());
    save(details("api")).await.assert_status_ok();
    let updated = repo.find_by_id("api").await.unwrap().unwrap();
    assert_eq!(updated.created_at, created.created_at);
    assert_eq!(updated.display_name.as_deref(), Some("Platform docs"));
    assert_eq!(updated.description.as_deref(), Some("$repo_url"));
    assert_eq!(updated.mainline_branch.as_deref(), Some("stable"));
    assert_eq!(
        updated.repo_url.as_deref(),
        Some("https://example.org/repo")
    );
    assert!(updated.review_enabled);
    assert_eq!(updated.maintainers.len(), 2);
    assert_eq!(
        updated.maintainers[0].lekton_user_id.as_deref(),
        Some("admin")
    );
    assert_eq!(updated.maintainers[1].name.as_deref(), Some("$$ROOT"));
    let rows = list().await.json::<Vec<SourceInfo>>();
    assert_eq!(rows[0].maintainers.len(), 1);
    assert_eq!(
        rows[0].maintainers[0].email.as_deref(),
        Some("team@example.org")
    );
    assert!(roles
        .replace_for_user("owner", 1, vec![grant(Scope::Global)])
        .await
        .unwrap());
    assert!(!save(details("nonexistent"))
        .await
        .status_code()
        .is_success());
    assert!(!app
        .post(SaveSource::PATH)
        .add_cookie(cookie.clone())
        .form(&full)
        .await
        .status_code()
        .is_success());
    assert!(!app
        .post(DeleteSource::PATH)
        .add_cookie(cookie.clone())
        .form(&delete)
        .await
        .status_code()
        .is_success());
    assert!(roles.replace_for_user("owner", 2, vec![]).await.unwrap());
    assert!(!list().await.status_code().is_success());
    assert!(!save(details("api")).await.status_code().is_success());
    app.post(DeleteSource::PATH)
        .add_cookie(root)
        .form(&delete)
        .await
        .assert_status_ok();
    assert!(repo.find_by_id("api").await.unwrap().is_none());
    assert_eq!(
        env.db
            .collection::<Document>("documents")
            .count_documents(doc! {})
            .await
            .unwrap(),
        2
    );
    let events = env
        .app_state
        .audit_repo
        .history(
            AuditFilter {
                kind: Some(AuditKind::Source),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap()
        .events;
    assert_eq!(
        events
            .iter()
            .filter(|e| e.outcome == Outcome::Applied)
            .count(),
        4
    );
    assert!(events
        .iter()
        .any(|e| e.outcome == Outcome::Denied && e.actor_id == "owner"));
    for e in events.iter().filter(|e| e.outcome == Outcome::Applied) {
        assert!(events
            .iter()
            .any(|i| i.request_id == e.request_id && i.outcome == Outcome::Requested));
    }
    let raw = env.db.collection::<Document>("audit_events");
    for field in ["maintainers", "description", "repo_url"] {
        let leaked = raw
            .count_documents(doc! {(field):{"$exists":true}})
            .await
            .unwrap();
        assert_eq!(leaked, 0, "Audit exposed {field}");
    }
    // Simulate a delegated update already in flight when the admin deleted metadata.
    assert!(matches!(
        repo.save_details("api", None, None, vec![], false).await,
        Err(lekton::error::AppError::NotFound(_))
    ));
    assert!(repo.find_by_id("api").await.unwrap().is_none());
    let mut registration = full;
    registration[0] = ("id", "future");
    app.post(SaveSource::PATH)
        .add_cookie(env.auth_cookie(&admin))
        .form(&registration)
        .await
        .assert_status_ok();
    assert!(repo.find_by_id("future").await.unwrap().is_some());
    // The test database rejects any further intent. No metadata can change.
    env.db
        .run_command(doc! {"collMod":"audit_events","validator":{"outcome":{"$ne":"requested"}}})
        .await
        .unwrap();
    assert!(!app
        .post(SaveSource::PATH)
        .add_cookie(env.auth_cookie(&admin))
        .form(&full)
        .await
        .status_code()
        .is_success());
    assert!(repo.find_by_id("api").await.unwrap().is_none());
}
