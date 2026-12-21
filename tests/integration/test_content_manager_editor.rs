//! A global Content Manager writes hand-authored pages within the levels
//! they can read; every save is audited, and only page editors may upload.

use crate::common;

use axum::{
    body::Body, extract::State, http::Request, response::IntoResponse, routing::post, Router,
};
use axum_test::multipart::{MultipartForm, Part};
use lekton::app::AppState;
use lekton::auth::models::AuthenticatedUser;
use lekton::db::audit_repository::{
    AuditDetails, AuditFilter, AuditKind, ContentOperation, Outcome,
};
use lekton::db::auth_models::User;
use lekton::editor::component::{GetDocContent, ListEditorAccessLevels, SaveDocContent};
use leptos::{prelude::provide_context, server_fn::ServerFn};

async fn server_fn(State(state): State<AppState>, request: Request<Body>) -> impl IntoResponse {
    leptos_axum::handle_server_fns_with_context(move || provide_context(state.clone()), request)
        .await
}

fn editor_server(env: &common::TestEnv) -> axum_test::TestServer {
    axum_test::TestServer::new(
        Router::new()
            .route(GetDocContent::PATH, post(server_fn))
            .route(SaveDocContent::PATH, post(server_fn))
            .route(ListEditorAccessLevels::PATH, post(server_fn))
            .with_state(env.app_state.clone()),
    )
}

/// A reader of `internal`, optionally holding a global Content Manager grant.
async fn reader(env: &common::TestEnv, id: &str, content_manager: bool) -> AuthenticatedUser {
    env.user_repo
        .create_user(User {
            id: id.into(),
            email: format!("{id}@test.com"),
            name: None,
            provider_sub: format!("sub-{id}"),
            provider_type: "oidc".into(),
            is_admin: false,
            assigned_access_levels: vec!["internal".into()],
            effective_access_levels: vec!["internal".into()],
            budget_plan: None,
            can_write: false,
            can_read_draft: false,
            can_write_draft: false,
            created_at: chrono::Utc::now(),
            last_login_at: None,
        })
        .await
        .unwrap();
    if content_manager {
        env.grant_content_manager(id).await;
    }
    AuthenticatedUser {
        user_id: id.into(),
        email: format!("{id}@test.com"),
        name: None,
        is_admin: false,
    }
}

fn save(slug: &str, level: &str) -> SaveDocContent {
    SaveDocContent {
        slug: slug.into(),
        title: format!("Page {slug}"),
        html_content: "<p>Body</p>".into(),
        access_level: level.into(),
        parent_slug: None,
        order: 0,
    }
}

/// `Ok(())` or the error text of a server function call.
async fn call<T: serde::Serialize>(
    server: &axum_test::TestServer,
    env: &common::TestEnv,
    user: &AuthenticatedUser,
    path: &str,
    args: &T,
) -> Result<String, String> {
    let response = server
        .post(path)
        .add_cookie(env.auth_cookie(user))
        .form(args)
        .await;
    match response.status_code().is_success() {
        true => Ok(response.text()),
        false => Err(response.text()),
    }
}

/// (operation, slug, level, outcome) for each content event, oldest first.
type Row = (
    Option<ContentOperation>,
    Option<String>,
    Option<String>,
    Outcome,
);

async fn content_events(env: &common::TestEnv, actor: &str) -> Vec<Row> {
    let mut events = env
        .app_state
        .audit_repo
        .history(
            AuditFilter {
                kind: Some(AuditKind::Content),
                actor_id: Some(actor.into()),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap()
        .events;
    events.reverse();
    events
        .into_iter()
        .map(|e| match e.details {
            AuditDetails::Content {
                operation,
                slug,
                access_level,
            } => (operation, slug, access_level, e.outcome),
            other => panic!("unexpected event {other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn content_managers_edit_readable_pages_and_every_save_is_audited() {
    let env = common::TestEnv::start().await;
    let server = editor_server(&env);
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let cm = reader(&env, "cm", true).await;
    let plain = reader(&env, "plain", false).await;
    let page = |name: &str| format!("guides/{name}-{}", uuid::Uuid::new_v4());
    let (own, secret) = (page("own"), page("secret"));

    // Without the role nothing opens or saves, and the refusal names no page.
    let denied = call(
        &server,
        &env,
        &plain,
        SaveDocContent::PATH,
        &save(&own, "internal"),
    )
    .await;
    assert!(denied.unwrap_err().contains("Insufficient permissions"));
    assert!(call(
        &server,
        &env,
        &plain,
        ListEditorAccessLevels::PATH,
        &ListEditorAccessLevels {}
    )
    .await
    .is_err());
    assert_eq!(
        content_events(&env, "plain").await,
        vec![(None, None, None, Outcome::Denied)]
    );

    // The picker offers only levels the Content Manager reads.
    let levels = call(
        &server,
        &env,
        &cm,
        ListEditorAccessLevels::PATH,
        &ListEditorAccessLevels {},
    )
    .await
    .unwrap();
    let levels: Vec<serde_json::Value> = serde_json::from_str(&levels).unwrap();
    let mut names: Vec<&str> = levels.iter().map(|l| l["name"].as_str().unwrap()).collect();
    names.sort();
    assert_eq!(names, ["internal", "loggeduser", "public"]);

    // Create, reopen and update a page at a readable level.
    call(
        &server,
        &env,
        &cm,
        SaveDocContent::PATH,
        &save(&own, "internal"),
    )
    .await
    .unwrap();
    let opened = call(
        &server,
        &env,
        &cm,
        GetDocContent::PATH,
        &GetDocContent { slug: own.clone() },
    )
    .await
    .unwrap();
    assert!(opened.contains("Page guides/own"), "{opened}");
    call(
        &server,
        &env,
        &cm,
        SaveDocContent::PATH,
        &save(&own, "internal"),
    )
    .await
    .unwrap();

    // Moving it to another level stays with Super Admins.
    let moved = call(
        &server,
        &env,
        &cm,
        SaveDocContent::PATH,
        &save(&own, "public"),
    )
    .await;
    assert!(moved.unwrap_err().contains("Only a Super Admin"));
    let doc = env.repo.find_by_slug(&own).await.unwrap().unwrap();
    assert_eq!(doc.access_level, "internal");

    // Not a new page they could not read, nor an existing one.
    let hidden = call(
        &server,
        &env,
        &cm,
        SaveDocContent::PATH,
        &save(&secret, "architect"),
    )
    .await;
    assert!(hidden
        .unwrap_err()
        .contains("Choose an access level you can read"));
    call(
        &server,
        &env,
        &admin,
        SaveDocContent::PATH,
        &save(&secret, "architect"),
    )
    .await
    .unwrap();
    let open = call(
        &server,
        &env,
        &cm,
        GetDocContent::PATH,
        &GetDocContent {
            slug: secret.clone(),
        },
    )
    .await;
    assert!(open.unwrap_err().contains("You can't edit this page"));
    let overwrite = call(
        &server,
        &env,
        &cm,
        SaveDocContent::PATH,
        &save(&secret, "architect"),
    )
    .await;
    assert!(overwrite.unwrap_err().contains("You can't edit this page"));
    let doc = env.repo.find_by_slug(&secret).await.unwrap().unwrap();
    assert_eq!(doc.title, format!("Page {secret}"));

    // Intent then outcome for each permitted save; level refusals name the page.
    let internal = || Some("internal".to_string());
    let create = Some(ContentOperation::Create);
    let update = Some(ContentOperation::Update);
    assert_eq!(
        content_events(&env, "cm").await,
        vec![
            (create, Some(own.clone()), internal(), Outcome::Requested),
            (create, Some(own.clone()), internal(), Outcome::Applied),
            (update, Some(own.clone()), internal(), Outcome::Requested),
            (update, Some(own.clone()), internal(), Outcome::Applied),
            (
                update,
                Some(own.clone()),
                Some("public".into()),
                Outcome::Denied
            ),
            (
                create,
                Some(secret.clone()),
                Some("architect".into()),
                Outcome::Denied
            ),
            (
                update,
                Some(secret.clone()),
                Some("architect".into()),
                Outcome::Denied
            ),
        ]
    );
    assert_eq!(
        content_events(&env, "admin").await,
        vec![
            (
                create,
                Some(secret.clone()),
                Some("architect".into()),
                Outcome::Requested
            ),
            (
                create,
                Some(secret.clone()),
                Some("architect".into()),
                Outcome::Applied
            ),
        ]
    );
}

#[tokio::test]
async fn only_page_editors_upload_editor_files() {
    let env = common::TestEnv::start().await;
    // No cookie jar: each request carries only its own session.
    let server = axum_test::TestServer::new(env.router.clone());
    let cm = reader(&env, "cm", true).await;
    let plain = reader(&env, "plain", false).await;
    let png = || {
        MultipartForm::new().add_part(
            "file",
            Part::bytes(b"\x89PNG\r\n\x1a\n".to_vec())
                .file_name("shot.png")
                .mime_type("image/png"),
        )
    };

    for path in ["/api/v1/upload-image", "/api/v1/editor/upload-asset"] {
        let refused = server
            .post(path)
            .add_cookie(env.auth_cookie(&plain))
            .multipart(png())
            .await;
        assert_eq!(refused.status_code(), 403, "{path}");
        server
            .post(path)
            .add_cookie(env.auth_cookie(&cm))
            .multipart(png())
            .await
            .assert_status_ok();
    }
}
