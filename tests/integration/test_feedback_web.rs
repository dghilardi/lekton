use crate::common;

use axum::{
    body::Body, extract::State, http::Request, response::IntoResponse, routing::post, Router,
};
use lekton::app::AppState;
use lekton::auth::authorization::{Grant, Role, Scope};
use lekton::db::audit_repository::{AuditFilter, AuditKind, Outcome};
use lekton::server::feedback::*;
use leptos::{prelude::provide_context, server_fn::ServerFn};
use mongodb::bson::{doc, DateTime, Document};

async fn server_fn(State(state): State<AppState>, request: Request<Body>) -> impl IntoResponse {
    leptos_axum::handle_server_fns_with_context(move || provide_context(state.clone()), request)
        .await
}

fn server(state: AppState) -> axum_test::TestServer {
    axum_test::TestServer::new(
        Router::new()
            .route(ListDocumentationFeedback::PATH, post(server_fn))
            .route(ListDocumentationFeedbackChoices::PATH, post(server_fn))
            .route(ResolveDocumentationFeedback::PATH, post(server_fn))
            .route(MarkDocumentationFeedbackDuplicate::PATH, post(server_fn))
            .route(CompleteDocumentationDelivery::PATH, post(server_fn))
            .with_state(state),
    )
}

async fn seed(env: &common::TestEnv) {
    let now = DateTime::now();
    for slug in ["one", "other"] {
        env.db
            .collection::<Document>("documents")
            .insert_one(doc! {
                "slug":slug, "is_latest":true, "source_id":slug, "title":slug, "s3_key":slug, "access_level":"public",
                "service_owner":"docs","tags":[],"backlinks":[],"links_out":[],"last_updated":now
            })
            .await
            .unwrap();
    }
    for (id, slug) in [
        ("primary", "one"),
        ("copy", "one"),
        ("private", "other"),
        ("missing", "gone"),
    ] {
        let delivery = |source: &str| {
            doc! {
                "id":format!("{id}-{source}"),"source_id":source, "status":"pending",
                "created_by":"agent","created_at":now,
            }
        };
        env.db.collection::<Document>("documentation_feedback").insert_one(doc!{
            "id":id, "kind":"improvement", "status":"in_review", "title":id, "summary":"Example",
            "created_by":"reader", "created_at":now, "target_resource_uri":format!("lekton://docs/{slug}"),
            "related_feedback_ids":["private"], "related_resources":["lekton://docs/other"],
            "revision":0, "claimed_by":"agent", "claimed_at": now,
            "deliveries":[delivery("one"),delivery("other")],
        }).await.unwrap();
    }
}

#[tokio::test]
async fn web_checks_both_duplicate_targets_delivery_ownership_and_revocation() {
    let env = common::TestEnv::start().await;
    seed(&env).await;
    let user = env.create_test_user("owner", "owner@test.com", false).await;
    let cookie = env.auth_cookie(&user);
    let server = server(env.app_state.clone());
    let list = |query: Option<&str>| {
        server
            .post(ListDocumentationFeedback::PATH)
            .form(&ListDocumentationFeedback {
                page: 0,
                per_page: 20,
                kind: None,
                status: None,
                query: query.map(str::to_owned),
            })
    };
    let resolve = |id: &str| {
        server
            .post(ResolveDocumentationFeedback::PATH)
            .add_cookie(cookie.clone())
            .form(&ResolveDocumentationFeedback {
                id: id.into(),
                resolution_note: Some("sensitive".into()),
            })
    };
    let duplicate = |id: &str, other: &str| {
        server
            .post(MarkDocumentationFeedbackDuplicate::PATH)
            .add_cookie(cookie.clone())
            .form(&MarkDocumentationFeedbackDuplicate {
                id: id.into(),
                duplicate_of: other.into(),
                resolution_note: None,
            })
    };
    let complete = |delivery: &str| {
        server
            .post(CompleteDocumentationDelivery::PATH)
            .add_cookie(cookie.clone())
            .form(&CompleteDocumentationDelivery {
                feedback_id: "primary".into(),
                delivery_id: delivery.into(),
                note: "sensitive".into(),
            })
    };
    assert!(!list(None).await.status_code().is_success());
    assert!(!resolve("primary").await.status_code().is_success());
    let roles = &env.app_state.role_repo;
    let grant = |scope| Grant {
        role: Role::SourceMaintainer,
        scope,
        expires_at: None,
    };
    assert!(roles
        .replace_for_user("owner", 0, vec![grant(Scope::Source("one".into()))])
        .await
        .unwrap());
    let response = list(None).add_cookie(cookie.clone()).await;
    response.assert_status_ok();
    let page = response.json::<DocumentationFeedbackAdminListResult>();
    assert_eq!(page.total, 2);
    assert!(!response.text().contains("private"));
    assert!(!response.text().contains("other"));
    assert_eq!(page.items[0].deliveries.len(), 1);
    assert_eq!(
        page.items[0].target_resource_uri.as_deref(),
        Some("lekton://docs/one")
    );
    for term in ["private", "lekton://docs/other"] {
        let result = list(Some(term))
            .add_cookie(cookie.clone())
            .await
            .json::<DocumentationFeedbackAdminListResult>();
        assert_eq!(result.total, 0);
    }
    env.db
        .collection::<Document>("documents")
        .update_one(doc! {"slug":"one"}, doc! {"$set":{"access_level":"secret"}})
        .await
        .unwrap();
    let redacted = list(None)
        .add_cookie(cookie.clone())
        .await
        .json::<DocumentationFeedbackAdminListResult>();
    assert_eq!(redacted.total, 2);
    assert!(redacted
        .items
        .iter()
        .all(|i| i.target_resource_uri.is_none()));
    let choices = server
        .post(ListDocumentationFeedbackChoices::PATH)
        .add_cookie(cookie.clone())
        .form(&ListDocumentationFeedbackChoices {})
        .await
        .json::<Vec<DocumentationFeedbackChoice>>();
    assert_eq!(choices.len(), 2);
    assert!(choices
        .iter()
        .all(|c| matches!(c.id.as_str(), "primary" | "copy")));
    assert!(!resolve("missing").await.status_code().is_success());
    assert!(!resolve("private").await.status_code().is_success());
    assert!(!duplicate("primary", "private")
        .await
        .status_code()
        .is_success());
    assert!(!duplicate("private", "copy")
        .await
        .status_code()
        .is_success());
    assert!(!complete("primary-other").await.status_code().is_success());
    complete("primary-one").await.assert_status_ok();
    duplicate("copy", "primary").await.assert_status_ok();
    let repo = &env.documentation_feedback_repo;
    let item = repo.find_by_id("primary").await.unwrap().unwrap();
    assert_eq!(item.revision, 1);
    assert_eq!(
        item.deliveries[0].completion.as_ref().unwrap().completed_by,
        "owner"
    );
    assert!(item.deliveries[1].completion.is_none());
    assert_eq!(
        repo.find_by_id("copy")
            .await
            .unwrap()
            .unwrap()
            .duplicate_of
            .as_deref(),
        Some("primary")
    );
    assert_eq!(
        repo.find_by_id("private").await.unwrap().unwrap().revision,
        0
    );

    assert!(roles
        .replace_for_user("owner", 1, vec![grant(Scope::Global)])
        .await
        .unwrap());
    let hidden = list(Some("lekton://docs/one"))
        .add_cookie(cookie.clone())
        .await
        .json::<DocumentationFeedbackAdminListResult>();
    assert_eq!(hidden.total, 0);
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let full = list(Some("lekton://docs/one"))
        .add_cookie(env.auth_cookie(&admin))
        .await
        .json::<DocumentationFeedbackAdminListResult>();
    assert_eq!(full.total, 2);
    resolve("missing").await.assert_status_ok();
    assert!(roles.replace_for_user("owner", 2, vec![]).await.unwrap());
    assert!(!list(None)
        .add_cookie(cookie.clone())
        .await
        .status_code()
        .is_success());
    assert!(!complete("primary-one").await.status_code().is_success());
    let events = env
        .app_state
        .audit_repo
        .history(
            AuditFilter {
                kind: Some(AuditKind::Feedback),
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
        3
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e.outcome == Outcome::Denied)
            .count(),
        7
    );
    for write in events.iter().filter(|e| e.outcome == Outcome::Applied) {
        assert!(events
            .iter()
            .any(|e| e.request_id == write.request_id && e.outcome == Outcome::Requested));
    }
    assert!(events
        .iter()
        .all(|e| e.actor_id == "owner" && e.channel == "web"));
    let records = env.db.collection::<Document>("audit_events");
    assert_eq!(
        records
            .count_documents(
                doc! {"$or":[{"note":{"$exists":true}},{"resolution_note":{"$exists":true}}]}
            )
            .await
            .unwrap(),
        0
    );
    assert!(!serde_json::to_string(&events)
        .unwrap()
        .contains("sensitive"));
}
