mod common;

use axum::{
    body::Body,
    extract::State,
    http::{Request, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Router,
};
use lekton::app::AppState;
use lekton::auth::authorization::{Grant, Role, Scope};
use lekton::server::auth_fns::{GetNavigationHints, NavigationHints};
use lekton::server::reindex::GetSchemaEndpointReindexStatus;
use leptos::{prelude::provide_context, server_fn::ServerFn};

async fn server_fn(State(state): State<AppState>, request: Request<Body>) -> impl IntoResponse {
    leptos_axum::handle_server_fns_with_context(move || provide_context(state.clone()), request)
        .await
}

#[tokio::test]
async fn role_changes_take_effect_on_both_transports_with_the_same_session() {
    let env = common::TestEnv::start().await;
    let user = env
        .create_test_user("operator", "ops@test.com", false)
        .await;
    let cookie = env.auth_cookie(&user);
    let roles = &env.app_state.role_repo;
    let status_path = "/api/v1/admin/schemas/reindex-endpoints/status";
    let server = axum_test::TestServer::new(
        Router::new()
            .route(
                status_path,
                get(lekton::api::schemas::schema_endpoint_reindex_status_handler),
            )
            .route(GetSchemaEndpointReindexStatus::PATH, post(server_fn))
            .route(GetNavigationHints::PATH, post(server_fn))
            .with_state(env.app_state.clone()),
    );
    let rest = || server.get(status_path).add_cookie(cookie.clone());
    let web = || {
        server
            .post(GetSchemaEndpointReindexStatus::PATH)
            .form(&GetSchemaEndpointReindexStatus {})
            .add_cookie(cookie.clone())
    };

    let hints = |id: &str| {
        server
            .post(GetNavigationHints::PATH)
            .form(&GetNavigationHints { user_id: id.into() })
            .add_cookie(cookie.clone())
    };
    assert!(
        !hints("operator")
            .await
            .json::<NavigationHints>()
            .can_reindex
    );
    rest().await.assert_status(StatusCode::FORBIDDEN);
    assert!(!web().await.status_code().is_success());
    let grant = Grant {
        role: Role::PlatformOperator,
        scope: Scope::Global,
        expires_at: None,
    };
    assert!(roles
        .replace_for_user("operator", 0, vec![grant.clone()])
        .await
        .unwrap());
    env.app_state
        .schema_endpoint_reindex_state
        .outcome
        .record_failure("restricted-schema".to_string());
    assert!(
        hints("operator")
            .await
            .json::<NavigationHints>()
            .can_reindex
    );
    assert!(!hints("other").await.status_code().is_success());
    let response = rest().await;
    response.assert_status_ok();
    assert!(response.json::<serde_json::Value>()["last_error"].is_null());
    let response = web().await;
    response.assert_status_ok();
    assert!(!response.text().contains("restricted-schema"));
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let details = server
        .get(status_path)
        .add_cookie(env.auth_cookie(&admin))
        .await;
    assert!(details.text().contains("restricted-schema"));
    assert!(!roles.replace_for_user("operator", 0, vec![]).await.unwrap());
    assert_eq!(roles.for_user("operator").await.unwrap().revision, 1);
    assert!(roles.replace_for_user("operator", 1, vec![]).await.unwrap());
    assert!(!roles
        .replace_for_user("operator", 1, vec![grant])
        .await
        .unwrap());
    rest().await.assert_status(StatusCode::FORBIDDEN);
    assert!(
        !hints("operator")
            .await
            .json::<NavigationHints>()
            .can_reindex
    );
    assert!(!web().await.status_code().is_success());
}

#[tokio::test]
async fn demoted_admin_cannot_rely_on_a_stale_jwt() {
    let env = common::TestEnv::start().await;
    let mut stale = env
        .create_test_user("demoted", "demoted@test.com", false)
        .await;
    stale.is_admin = true;
    let server = axum_test::TestServer::new(
        Router::new()
            .route(
                "/reindex",
                post(lekton::api::schemas::trigger_schema_endpoint_reindex_handler),
            )
            .with_state(env.app_state.clone()),
    );
    server
        .post("/reindex")
        .add_cookie(env.auth_cookie(&stale))
        .await
        .assert_status(StatusCode::FORBIDDEN);
}
