mod common;

use axum::{http::StatusCode, routing::post, Router};
use lekton::api::feedback::resolve_feedback_handler;
use mongodb::bson::doc;
use serde_json::{json, Value};

#[tokio::test]
async fn resolution_requires_the_tokens_source_and_a_matching_claim() {
    let env = common::TestEnv::start().await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let created = env
        .server()
        .post("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "docs-ci",
            "allowed_scopes": ["docs/*"],
            "can_write": true,
            "feedback_source_id": "alpha"
        }))
        .await;
    created.assert_status(StatusCode::CREATED);
    let issued: Value = created.json();
    assert_eq!(issued["feedback_source_id"], "alpha");
    let bound = issued["raw_token"].as_str().unwrap();
    let unbound = env
        .create_service_token("legacy-db", vec!["*".into()], true)
        .await;
    let reader = env
        .create_service_token("reader", vec!["alpha".into()], false)
        .await;

    let collection = env
        .db
        .collection::<mongodb::bson::Document>("documentation_feedback");
    for id in ["alpha", "beta"] {
        collection
            .insert_one(doc! {
                "id": id, "status": "in_progress", "delivery_source_id": id
            })
            .await
            .unwrap();
    }

    let path = "/api/v1/feedback/resolve";
    let server = axum_test::TestServer::new(
        Router::new()
            .route(path, post(resolve_feedback_handler))
            .with_state(env.app_state.clone()),
    );
    let resolve = |token: &str, source: &str| {
        server.post(path).json(&json!({
            "service_token": token, "source_id": source, "feedback_ids": ["alpha", "beta"]
        }))
    };
    for (token, source) in [
        (bound, "beta"),
        (bound, "alpha/sub"),
        (&unbound, "alpha"),
        (&reader, "alpha"),
    ] {
        resolve(token, source)
            .await
            .assert_status(StatusCode::FORBIDDEN);
    }
    resolve(bound, "alpha")
        .await
        .assert_json(&json!({"resolved": ["alpha"], "skipped": ["beta"]}));
    resolve(bound, "alpha")
        .await
        .assert_json(&json!({"resolved": [], "skipped": ["alpha", "beta"]}));
    resolve("test-token", "beta")
        .await
        .assert_json(&json!({"resolved": ["beta"], "skipped": ["alpha"]}));
}
