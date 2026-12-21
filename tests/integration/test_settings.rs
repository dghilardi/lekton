use crate::common;

use axum::{
    body::Body, extract::State, http::Request, response::IntoResponse, routing::post, Router,
};
use lekton::{app::AppState, server::custom_css::SaveCustomCss};
use leptos::{prelude::provide_context, server_fn::ServerFn};

async fn server_fn(State(state): State<AppState>, request: Request<Body>) -> impl IntoResponse {
    leptos_axum::handle_server_fns_with_context(move || provide_context(state.clone()), request)
        .await
}

#[tokio::test]
async fn only_admins_can_save_portal_css() {
    let env = common::TestEnv::start().await;
    let user = env
        .create_test_user("reader", "reader@test.com", false)
        .await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let server = axum_test::TestServer::new(
        Router::new()
            .route(SaveCustomCss::PATH, post(server_fn))
            .with_state(env.app_state.clone()),
    );
    let css = "body { color: blue; }";
    let save = || {
        server
            .post(SaveCustomCss::PATH)
            .form(&SaveCustomCss { css: css.into() })
    };

    for response in [
        save().await,
        save().add_cookie(env.auth_cookie(&user)).await,
    ] {
        assert!(!response.status_code().is_success());
        assert!(env
            .settings_repo
            .get_settings()
            .await
            .unwrap()
            .custom_css
            .is_empty());
    }

    save()
        .add_cookie(env.auth_cookie(&admin))
        .await
        .assert_status_ok();
    assert_eq!(
        env.settings_repo.get_settings().await.unwrap().custom_css,
        css
    );
}

#[tokio::test]
async fn settings_default_returns_empty_css() {
    let env = common::TestEnv::start().await;

    let settings = env.settings_repo.get_settings().await.unwrap();
    assert_eq!(settings.key, "global");
    assert!(settings.custom_css.is_empty());
}

#[tokio::test]
async fn settings_set_and_get_custom_css() {
    let env = common::TestEnv::start().await;

    let css = ":root { --lekton-font-family: monospace; }";
    env.settings_repo.set_custom_css(css).await.unwrap();

    let settings = env.settings_repo.get_settings().await.unwrap();
    assert_eq!(settings.custom_css, css);
}

#[tokio::test]
async fn settings_update_custom_css() {
    let env = common::TestEnv::start().await;

    // Set initial CSS
    env.settings_repo
        .set_custom_css("body { color: red; }")
        .await
        .unwrap();

    // Update CSS
    env.settings_repo
        .set_custom_css("body { color: blue; }")
        .await
        .unwrap();

    let settings = env.settings_repo.get_settings().await.unwrap();
    assert_eq!(settings.custom_css, "body { color: blue; }");
}

#[tokio::test]
async fn settings_clear_custom_css() {
    let env = common::TestEnv::start().await;

    env.settings_repo
        .set_custom_css("body { color: red; }")
        .await
        .unwrap();

    env.settings_repo.set_custom_css("").await.unwrap();

    let settings = env.settings_repo.get_settings().await.unwrap();
    assert!(settings.custom_css.is_empty());
}
