use crate::common;

use lekton::db::documentation_feedback_models::{
    DeliveryStatus, DocumentationFeedback, DocumentationFeedbackKind, DocumentationFeedbackStatus,
    FeedbackDelivery,
};
use serde_json::json;

fn delivery(id: &str) -> FeedbackDelivery {
    FeedbackDelivery {
        id: id.into(),
        source_id: "docs-repo".into(),
        status: DeliveryStatus::Pending,
        pull_request_url: None,
        created_by: "agent".into(),
        created_at: chrono::Utc::now(),
        completion: None,
    }
}

/// An item in review with two pending deliveries, `lkd_a…` and `lkd_b…`.
fn in_review() -> DocumentationFeedback {
    let mut item = DocumentationFeedback {
        id: "df_1".into(),
        kind: DocumentationFeedbackKind::MissingInfo,
        status: DocumentationFeedbackStatus::Open,
        title: "t".into(),
        summary: "s".into(),
        related_resources: vec![],
        search_queries: vec![],
        created_by: "reporter".into(),
        created_at: chrono::Utc::now(),
        duplicate_of: None,
        resolution_note: None,
        related_feedback_ids: vec![],
        user_goal: None,
        missing_information: None,
        impact: None,
        suggested_target_resource: None,
        target_resource_uri: None,
        problem_summary: None,
        proposal: None,
        supporting_resources: vec![],
        expected_benefit: None,
        revision: 0,
        claimed_by: None,
        claimed_at: None,
        deliveries: vec![],
    };
    item.claim("agent", chrono::Utc::now()).unwrap();
    item.add_delivery("agent", delivery(A)).unwrap();
    item.add_delivery("agent", delivery(B)).unwrap();
    item.submit_for_review("agent").unwrap();
    item
}

const A: &str = "lkd_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B: &str = "lkd_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[tokio::test]
async fn sync_completes_deliveries_resolves_the_item_and_stores_the_reference() {
    let env = common::TestEnv::start().await;
    let server = env.server();
    let repo = &env.documentation_feedback_repo;
    repo.create(in_review()).await.unwrap();

    let last_sync = |token: &str| {
        server
            .post("/api/v1/deliveries/last-sync")
            .json(&json!({ "service_token": token, "source_id": "docs-repo" }))
    };
    let body: serde_json::Value = last_sync("test-token").await.json();
    assert_eq!(body, json!({ "reference": null }));

    // A read-only token cannot complete anything.
    let read_only = env
        .create_service_token("reader", vec!["*".into()], false)
        .await;
    server
        .post("/api/v1/deliveries/complete")
        .json(&json!({ "service_token": read_only, "source_id": "docs-repo", "delivery_ids": [A] }))
        .expect_failure()
        .await
        .assert_status_forbidden();

    let complete = |ids: serde_json::Value, sha: &str| {
        server.post("/api/v1/deliveries/complete").json(&json!({
            "service_token": "test-token",
            "source_id": "docs-repo",
            "reference": { "type": "git-commit", "value": sha },
            "delivery_ids": ids,
        }))
    };
    let body: serde_json::Value = complete(json!([A, A, "lkd_unknown"]), "c1").await.json();
    assert_eq!(body["completed"], json!([A]));
    assert_eq!(body["skipped"][0]["id"], "lkd_unknown");
    assert_eq!(body["skipped"].as_array().unwrap().len(), 1);
    let item = repo.find_by_id("df_1").await.unwrap().unwrap();
    assert_eq!(item.status, DocumentationFeedbackStatus::InReview);
    let completion = item.deliveries[0].completion.as_ref().unwrap();
    assert_eq!(completion.completed_by, "legacy");
    assert_eq!(completion.reference.as_ref().unwrap().value, "c1");

    let body: serde_json::Value = last_sync("test-token").await.json();
    assert_eq!(
        body,
        json!({ "reference": { "type": "git-commit", "value": "c1" } })
    );

    // A retry skips what is done and completes the rest.
    let body: serde_json::Value = complete(json!([A, B]), "c2").await.json();
    assert_eq!(body["completed"], json!([B]));
    assert_eq!(body["skipped"][0]["id"], A);
    let item = repo.find_by_id("df_1").await.unwrap().unwrap();
    assert_eq!(item.status, DocumentationFeedbackStatus::Resolved);
    let body: serde_json::Value = last_sync("test-token").await.json();
    assert_eq!(body["reference"]["value"], "c2");

    let events = env
        .app_state
        .audit_repo
        .history(Default::default(), None)
        .await
        .unwrap()
        .events;
    use lekton::db::audit_repository::{AuditDetails, FeedbackAction, Outcome};
    assert!(events
        .iter()
        .any(|e| e.actor_id == "reader" && e.outcome == Outcome::Denied));
    let writes: Vec<_> = events
        .iter()
        .filter(|e| e.outcome == Outcome::Applied)
        .collect();
    assert_eq!(writes.len(), 2);
    // A retry of A and a successful B share the second sync request.
    let retried = events
        .iter()
        .find(|e| e.outcome == Outcome::Rejected)
        .unwrap();
    assert!(matches!(&retried.details,AuditDetails::Feedback{delivery_id:Some(id),..} if id==A));
    assert!(writes.iter().any(|e| e.request_id == retried.request_id
        && matches!(&e.details,AuditDetails::Feedback{delivery_id:Some(id),..} if id==B)));
    for write in writes {
        assert!(
            matches!(&write.details, AuditDetails::Feedback {action:FeedbackAction::SyncDelivery,feedback_id:Some(id),..} if id=="df_1")
        );
        assert!(events
            .iter()
            .any(|e| e.request_id == write.request_id && e.outcome == Outcome::Requested));
    }
    let raw = env.db.collection::<mongodb::bson::Document>("audit_events");
    let row = raw
        .find_one(mongodb::bson::doc! {"outcome":"denied"})
        .await
        .unwrap()
        .unwrap();
    assert!(!row.to_string().contains(&read_only));
    assert!(!serde_json::to_string(&events)
        .unwrap()
        .contains("test-token"));
}

#[tokio::test]
async fn a_source_cannot_complete_another_sources_delivery() {
    let env = common::TestEnv::start().await;
    let repo = &env.documentation_feedback_repo;
    repo.create(in_review()).await.unwrap();
    let mut state = env.app_state.clone();
    state.features.sources = true;
    let server = axum_test::TestServer::new(
        axum::Router::new()
            .route(
                "/api/v1/deliveries/complete",
                axum::routing::post(lekton::api::deliveries::complete_deliveries_handler),
            )
            .with_state(state),
    );
    let complete = |source: &str| {
        server.post("/api/v1/deliveries/complete").json(&json!({
            "service_token": "test-token", "source_id": source, "delivery_ids": [A],
        }))
    };
    let body: serde_json::Value = complete("elsewhere").await.json();
    assert_eq!(body["completed"], json!([]));
    assert_eq!(
        body["skipped"][0]["reason"],
        "delivery belongs to another source"
    );
    let body: serde_json::Value = complete("docs-repo").await.json();
    assert_eq!(body["completed"], json!([A]));
}
