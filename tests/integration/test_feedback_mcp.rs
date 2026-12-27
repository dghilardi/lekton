use crate::common;

use axum::{middleware, Router};
use axum_test::TestServer;
use chrono::{Duration, Utc};
use common::TestEnv;
use lekton::app::FeatureFlags;
use lekton::auth::authorization::{Grant, Role, Scope};
use lekton::auth::guard::PermissionGuard;
use lekton::auth::token_service::TokenService;
use lekton::db::documentation_feedback_models::{
    DeliveryStatus, DocumentationFeedback, DocumentationFeedbackKind, DocumentationFeedbackStatus,
    FeedbackDelivery,
};
use lekton::db::models::Document;
use lekton::db::service_token_models::ServiceToken;
use lekton::db::source_models::DocumentSource;
use lekton::mcp::auth::{pat_auth_middleware, McpAuthState};
use lekton::mcp::protocol::refuse_newer_protocol;
use lekton::mcp::server::LektonMcpServer;
use lekton::rag::retrieval::RetrievalEngine;
use mongodb::bson::{doc, Document as Record};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, tower::StreamableHttpService, StreamableHttpServerConfig,
};
use serde_json::{json, Value};
use std::sync::Arc;

const LIST: &str = "list_documentation_feedback";
const SEARCH: &str = "search_documentation_feedback";
const CLAIM: &str = "claim_documentation_feedback";
const ADD: &str = "create_documentation_delivery";
const LINK: &str = "attach_delivery_pull_request";
const CANCEL: &str = "cancel_documentation_delivery";
const SUBMIT: &str = "submit_documentation_feedback_for_review";
const REOPEN: &str = "reopen_stale_documentation_claims";

/// Exercise the HTTP transport and PAT middleware on every call, including
/// calls made with the same token after the user's grants have changed.
fn mcp_server(env: &TestEnv) -> TestServer {
    mcp_server_with(env, None, env.app_state.features)
}

pub fn mcp_server_with(
    env: &TestEnv,
    retrieval: Option<Arc<RetrievalEngine>>,
    features: FeatureFlags,
) -> TestServer {
    mcp_server_in_mode(env, retrieval, features, false)
}

pub fn mcp_server_in_mode(
    env: &TestEnv,
    retrieval: Option<Arc<RetrievalEngine>>,
    features: FeatureFlags,
    stateful: bool,
) -> TestServer {
    let state = &env.app_state;
    let server = LektonMcpServer::new(
        state.document_repo.clone(),
        state.asset_repo.clone(),
        state.schema_repo.clone(),
        state.prompt_repo.clone(),
        state.user_prompt_preference_repo.clone(),
        state.documentation_feedback_repo.clone(),
        state.document_source_repo.clone(),
        state.storage_client.clone(),
        PermissionGuard::from_state(state),
        state.audit_repo.clone(),
        retrieval,
        features,
    );
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .disable_allowed_hosts()
            .with_stateful_mode(stateful)
            .with_json_response(true),
    );
    let auth = McpAuthState {
        service_token_repo: state.service_token_repo.clone(),
        user_repo: state.user_repo.clone(),
        allow_unlimited_pats: state.allow_unlimited_pats,
    };
    TestServer::new(
        Router::new()
            .nest_service("/mcp", service)
            .layer(middleware::from_fn(refuse_newer_protocol))
            .layer(middleware::from_fn_with_state(auth, pat_auth_middleware)),
    )
}

pub async fn pat(env: &TestEnv, id: &str, admin: bool) -> String {
    env.create_test_user(id, &format!("{id}@test.com"), admin)
        .await;
    issue_pat(env, id, Some(id.into()), None, None).await
}

async fn issue_pat(
    env: &TestEnv,
    id: &str,
    user_id: Option<String>,
    access_levels: Option<Vec<String>>,
    grants: Option<Vec<Grant>>,
) -> String {
    let raw = TokenService::generate_opaque_token();
    env.service_token_repo
        .create(ServiceToken {
            id: uuid::Uuid::new_v4().to_string(),
            name: id.into(),
            token_hash: TokenService::hash_token(&raw),
            allowed_scopes: vec![],
            token_type: "pat".into(),
            user_id,
            can_write: false,
            access_levels,
            grants,
            created_by: id.into(),
            created_at: Utc::now(),
            last_used_at: None,
            is_active: true,
        })
        .await
        .unwrap();
    raw
}

/// One JSON-RPC request and its reply.
pub async fn rpc(server: &TestServer, token: &str, method: &str, params: Value) -> Value {
    server
        .post("/mcp")
        .authorization_bearer(token)
        .add_header("accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc":"2.0", "id":1, "method":method, "params":params}))
        .await
        .json()
}

pub async fn call(
    server: &TestServer,
    token: &str,
    name: &str,
    args: Value,
) -> Result<Value, Value> {
    let params = json!({"name":name, "arguments":args});
    let reply = rpc(server, token, "tools/call", params).await;
    if let Some(error) = reply.get("error") {
        return Err(error.clone());
    }
    let result = &reply["result"];
    if result["isError"] == true {
        return Err(result.clone());
    }
    Ok(serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap())
}

async fn denied(server: &TestServer, token: &str, name: &str, args: Value) {
    let err = call(server, token, name, args).await.unwrap_err();
    assert_eq!(err["code"], -32600, "{name}: {err}");
}

fn grant(scope: Scope) -> Grant {
    Grant {
        role: Role::FeedbackManager,
        scope,
        expires_at: None,
    }
}

async fn set_grants(env: &TestEnv, grants: Vec<Grant>) {
    let roles = &env.app_state.role_repo;
    let revision = roles.for_user("agent").await.unwrap().revision;
    assert!(roles
        .replace_for_user("agent", revision, grants)
        .await
        .unwrap());
}

pub fn document(slug: &str, source: &str) -> Document {
    Document {
        slug: slug.into(),
        title: slug.into(),
        summary: None,
        s3_key: slug.into(),
        access_level: "public".into(),
        is_draft: false,
        service_owner: source.into(),
        last_updated: Utc::now(),
        tags: vec![],
        links_out: vec![],
        backlinks: vec![],
        parent_slug: None,
        order: 0,
        is_hidden: false,
        content_hash: None,
        metadata_hash: None,
        is_archived: false,
        source_path: Some(format!("docs/{slug}.md")),
        source_id: Some(source.into()),
        release: None,
        is_latest: true,
        needs_reindex: false,
        skip_rag: false,
    }
}

fn feedback(id: &str, slug: &str) -> DocumentationFeedback {
    let uri = format!("lekton://docs/{slug}");
    DocumentationFeedback {
        id: id.into(),
        kind: DocumentationFeedbackKind::Improvement,
        status: DocumentationFeedbackStatus::Open,
        title: format!("Report {id}"),
        summary: "summary".into(),
        related_resources: vec![uri.clone()],
        search_queries: vec![],
        created_by: "reporter@test.com".into(),
        created_at: Utc::now(),
        duplicate_of: None,
        resolution_note: None,
        related_feedback_ids: vec![],
        user_goal: None,
        missing_information: None,
        impact: None,
        suggested_target_resource: None,
        target_resource_uri: Some(uri),
        problem_summary: None,
        proposal: None,
        supporting_resources: vec![],
        expected_benefit: None,
        revision: 0,
        claimed_by: None,
        claimed_at: None,
        deliveries: vec![],
    }
}

fn delivery(source: &str) -> FeedbackDelivery {
    FeedbackDelivery {
        id: format!("lkd_{source}"),
        source_id: source.into(),
        status: DeliveryStatus::Pending,
        pull_request_url: Some(format!("https://example.org/{source}/pull/1")),
        created_by: "agent".into(),
        created_at: Utc::now(),
        completion: None,
    }
}

#[tokio::test]
async fn scoped_list_limits_counts_filters_and_metadata_and_rechecks_grants() {
    let env = TestEnv::start().await;
    let server = mcp_server(&env);
    let agent = pat(&env, "agent", false).await;
    let admin = pat(&env, "admin", true).await;
    for source in ["mine", "foreign"] {
        env.document_source_repo
            .upsert(DocumentSource {
                id: source.into(),
                display_name: None,
                repo_url: Some(format!("https://example.org/{source}")),
                mainline_branch: Some("main".into()),
                maintainers: vec![],
                description: None,
                review_enabled: false,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            })
            .await
            .unwrap();
    }
    for doc in [
        document("guide", "mine"),
        document("other", "foreign"),
        Document {
            access_level: "secret".into(),
            ..document("restricted", "mine")
        },
        Document {
            is_draft: true,
            ..document("draft", "mine")
        },
        Document {
            is_archived: true,
            ..document("archived", "mine")
        },
    ] {
        env.repo.create_or_update(doc).await.unwrap();
    }
    let mut item = feedback("allowed", "guide");
    for slug in ["other", "restricted", "draft", "archived", "unknown"] {
        item.related_resources.push(format!("lekton://docs/{slug}"));
    }
    item.suggested_target_resource = Some("lekton://docs/other".into());
    item.claim("agent", Utc::now()).unwrap();
    item.deliveries = vec![delivery("mine"), delivery("foreign")];
    let mut own = feedback("own", "other");
    own.created_by = "agent@test.com".into();
    for report in [item, own, feedback("unresolved", "absent")] {
        env.documentation_feedback_repo
            .create(report)
            .await
            .unwrap();
    }

    let scoped = grant(Scope::Source("mine".into()));
    let mut expired = scoped.clone();
    expired.expires_at = Some(Utc::now() - Duration::hours(1));
    for grants in [vec![], vec![expired]] {
        set_grants(&env, grants).await;
        denied(&server, &agent, LIST, json!({})).await;
        denied(&server, &agent, REOPEN, json!({})).await;
    }
    set_grants(
        &env,
        vec![Grant {
            role: Role::SourceMaintainer,
            ..scoped
        }],
    )
    .await;
    let page = call(&server, &agent, LIST, json!({"status":"all","limit":1}))
        .await
        .unwrap();
    assert_eq!(page["total"], 1);
    let item = &page["items"][0];
    assert_eq!(item["id"], "allowed");
    assert_eq!(item["related_resources"], json!(["lekton://docs/guide"]));
    assert!(item["suggested_target_resource"].is_null());
    assert_eq!(
        item["targets"],
        json!([{"slug":"guide","source_path":"docs/guide.md",
        "source_id":"mine","repo_url":"https://example.org/mine","mainline_branch":"main"}])
    );
    assert_eq!(item["deliveries"].as_array().unwrap().len(), 1);
    assert_eq!(item["deliveries"][0]["id"], "lkd_mine");
    assert!(!page.to_string().contains("foreign"));
    denied(
        &server,
        &agent,
        LIST,
        json!({"status":"all", "delivery_source_id":" foreign "}),
    )
    .await;
    let filtered = call(
        &server,
        &agent,
        LIST,
        json!({"status":"all","delivery_source_id":"mine"}),
    )
    .await
    .unwrap();
    assert_eq!(filtered["total"], 1);

    set_grants(&env, vec![grant(Scope::Global)]).await;
    let global = call(&server, &agent, LIST, json!({"status":"all"}))
        .await
        .unwrap();
    assert_eq!(global["total"], 3);
    assert!(global.to_string().contains("lkd_foreign"));
    assert!(!global.to_string().contains("restricted"));
    set_grants(&env, vec![]).await;
    denied(&server, &agent, LIST, json!({})).await;
    denied(&server, &agent, REOPEN, json!({})).await;
    let all = call(&server, &admin, LIST, json!({"status":"all"}))
        .await
        .unwrap();
    assert_eq!(all["total"], 3);
    assert!(all.to_string().contains("docs/restricted.md"));
}

#[tokio::test]
async fn workflow_checks_both_sources_after_moves_and_audits_each_action() {
    let env = TestEnv::start().await;
    let server = mcp_server(&env);
    let agent = pat(&env, "agent", false).await;
    set_grants(&env, vec![grant(Scope::Source("mine".into()))]).await;
    env.repo
        .create_or_update(document("guide", "mine"))
        .await
        .unwrap();
    let mut item = feedback("report", "guide");
    item.deliveries.push(FeedbackDelivery {
        status: DeliveryStatus::Cancelled,
        ..delivery("foreign")
    });
    let repo = &env.documentation_feedback_repo;
    repo.create(item).await.unwrap();
    let id = json!({"feedback_id":"report"});
    let add = json!({"feedback_id":"report", "source_id":"mine"});
    let claimed = call(&server, &agent, CLAIM, id.clone()).await.unwrap();
    assert_eq!(claimed["deliveries"], json!([]));
    denied(
        &server,
        &agent,
        ADD,
        json!({"feedback_id":"report","source_id":"foreign"}),
    )
    .await;
    denied(
        &server,
        &agent,
        CANCEL,
        json!({"delivery_id":"lkd_foreign"}),
    )
    .await;
    let created = call(&server, &agent, ADD, add.clone()).await.unwrap();
    assert_eq!(created["deliveries"].as_array().unwrap().len(), 1);
    let delivery_id = &created["deliveries"][0]["id"];
    let link =
        json!({"delivery_id":delivery_id, "pull_request_url":"https://example.org/private-url"});
    let cancel = json!({"delivery_id":delivery_id});

    // Missing parameters are rejected by rmcp before the handler runs.
    let malformed = call(&server, &agent, LINK, cancel.clone())
        .await
        .unwrap_err();
    assert_eq!(malformed["isError"], true);
    let invalid = call(
        &server,
        &agent,
        LINK,
        json!({
            "delivery_id":delivery_id, "pull_request_url":"invalid-url"
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(invalid["code"], -32602);

    // An ambiguous target requires global permission even when the latest
    // release and the delivery are both in scope.
    env.repo
        .create_or_update(Document {
            release: Some("old".into()),
            is_latest: false,
            ..document("guide", "elsewhere")
        })
        .await
        .unwrap();
    denied(&server, &agent, CLAIM, id.clone()).await;
    denied(&server, &agent, LINK, link.clone()).await;
    let page = call(&server, &agent, LIST, json!({"status":"all"}))
        .await
        .unwrap();
    assert_eq!(page["total"], 0);
    env.repo
        .create_or_update(document("guide", "elsewhere"))
        .await
        .unwrap();
    for (name, args) in [
        (ADD, add),
        (LINK, link.clone()),
        (CANCEL, cancel.clone()),
        (SUBMIT, id.clone()),
    ] {
        denied(&server, &agent, name, args).await;
    }
    let unchanged = repo.find_by_id("report").await.unwrap().unwrap();
    assert_eq!(unchanged.revision, 2);
    assert_eq!(unchanged.deliveries.len(), 2);
    assert!(unchanged.deliveries[1].pull_request_url.is_none());

    set_grants(
        &env,
        vec![
            grant(Scope::Source("mine".into())),
            grant(Scope::Source("elsewhere".into())),
        ],
    )
    .await;
    for (name, args) in [(LINK, link), (SUBMIT, id), (CANCEL, cancel)] {
        let response = call(&server, &agent, name, args).await.unwrap();
        assert_eq!(response["deliveries"].as_array().unwrap().len(), 1);
        assert!(!response.to_string().contains("foreign"));
    }
    let stored = repo.find_by_id("report").await.unwrap().unwrap();
    assert_eq!(stored.deliveries[0].id, "lkd_foreign");
    assert_eq!(stored.deliveries[1].status, DeliveryStatus::Cancelled);
    assert_eq!(stored.status, DocumentationFeedbackStatus::InProgress);

    let events = env.db.collection::<Record>("audit_events");
    for loaded in [false, true] {
        let event = events
            .find_one(doc! {"action":"feedback.link_delivery",
            "outcome":"rejected","feedback_id":{"$exists":loaded}})
            .await
            .unwrap()
            .unwrap();
        // Only a delivery resolved from storage may appear in the audit.
        if loaded {
            assert_eq!(
                event.get_str("delivery_id").unwrap(),
                delivery_id.as_str().unwrap()
            );
        } else {
            assert!(!event.contains_key("delivery_id"));
        }
        assert!(!event.to_string().contains("invalid-url"));
    }
    for action in [
        "feedback.claim",
        "feedback.add_delivery",
        "feedback.link_delivery",
        "feedback.submit",
        "feedback.cancel_delivery",
    ] {
        let applied = events
            .find_one(
                doc! {"actor_id":"agent", "channel":"mcp", "feedback_id":"report",
                "action":action,"outcome":"applied"},
            )
            .await
            .unwrap()
            .unwrap();
        assert!(!applied.contains_key("affected"));
        assert!(!applied.to_string().contains("private-url"));
        assert_eq!(
            events
                .count_documents(doc! {"action": action, "outcome":"requested",
                "request_id": applied.get_str("request_id").unwrap()})
                .await
                .unwrap(),
            1
        );
        assert!(
            events
                .count_documents(doc! {"action":action, "outcome":"denied"})
                .await
                .unwrap()
                > 0
        );
    }
}

#[tokio::test]
async fn stale_reopening_requires_scope_over_target_and_pending_deliveries() {
    let env = TestEnv::start().await;
    let server = mcp_server(&env);
    let agent = pat(&env, "agent", false).await;
    let admin = pat(&env, "admin", true).await;
    set_grants(&env, vec![grant(Scope::Source("mine".into()))]).await;
    for source in ["mine", "other"] {
        env.repo
            .create_or_update(document(source, source))
            .await
            .unwrap();
    }
    let repo = &env.documentation_feedback_repo;
    for (id, target, source) in [
        ("ok", "mine", "mine"),
        ("mixed", "mine", "other"),
        ("outside", "other", "mine"),
        ("missing", "unknown", "mine"),
    ] {
        let mut item = feedback(id, target);
        item.claim("claimant", Utc::now() - Duration::days(30))
            .unwrap();
        let mut pending = delivery(source);
        pending.id = format!("lkd_{id}");
        item.add_delivery("claimant", pending).unwrap();
        item.submit_for_review("claimant").unwrap();
        repo.create(item).await.unwrap();
    }

    let mut fresh = feedback("fresh", "mine");
    fresh.claim("claimant", Utc::now()).unwrap();
    fresh.add_delivery("claimant", delivery("mine")).unwrap();
    repo.create(fresh).await.unwrap();

    let result = call(&server, &agent, REOPEN, json!({})).await.unwrap();
    assert_eq!(result["reopened"], 1);
    let reopened = repo.find_by_id("ok").await.unwrap().unwrap();
    assert_eq!(reopened.status, DocumentationFeedbackStatus::Open);
    assert!(reopened.claimed_by.is_none());
    assert_eq!(reopened.deliveries[0].status, DeliveryStatus::Cancelled);
    for id in ["mixed", "outside", "missing"] {
        let item = repo.find_by_id(id).await.unwrap().unwrap();
        assert_eq!(item.status, DocumentationFeedbackStatus::InReview);
        assert_eq!(item.deliveries[0].status, DeliveryStatus::Pending);
    }
    // A global grant cannot substitute for claimant status. Only a
    // current administrator may cancel another claimant's delivery.
    set_grants(&env, vec![grant(Scope::Global)]).await;
    let cancel = json!({"delivery_id":"lkd_mine"});
    denied(&server, &agent, CANCEL, cancel.clone()).await;
    let cancelled = call(&server, &admin, CANCEL, cancel).await.unwrap();
    assert_eq!(cancelled["deliveries"][0]["status"], "cancelled");

    set_grants(&env, vec![]).await;
    denied(&server, &agent, REOPEN, json!({})).await;
    let all = call(&server, &admin, REOPEN, json!({})).await.unwrap();
    assert_eq!(all["reopened"], 3);
    let events = env.db.collection::<Record>("audit_events");
    for (actor, count) in [("agent", 1), ("admin", 3)] {
        let filter = doc! {
            "actor_id": actor,
            "action": "feedback.reopen_stale",
            "channel": "mcp",
            "outcome": "applied",
            "affected": count,
            "feedback_id": {"$exists": false},
        };
        assert_eq!(events.count_documents(filter).await.unwrap(), 1);
    }
    assert_eq!(
        events
            .count_documents(doc! {"action":"feedback.reopen_stale","outcome":"requested"})
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        events
            .count_documents(doc! {"action":"feedback.reopen_stale","outcome":"denied",
            "affected":{"$exists":false}})
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn rejected_conflicting_and_unauditable_writes_leave_feedback_unchanged() {
    let env = TestEnv::start().await;
    let server = mcp_server(&env);
    let admin = pat(&env, "admin", true).await;
    let repo = &env.documentation_feedback_repo;
    repo.create(feedback("report", "guide")).await.unwrap();
    let events = env.db.collection::<Record>("audit_events");
    call(
        &server,
        &admin,
        CLAIM,
        json!({"feedback_id":"raw-submitted-id"}),
    )
    .await
    .unwrap_err();
    let rejected = events
        .find_one(doc! {"action":"feedback.claim","outcome":"rejected"})
        .await
        .unwrap()
        .unwrap();
    assert!(!rejected.contains_key("feedback_id"));
    assert!(!rejected.to_string().contains("raw-submitted-id"));

    // A legacy row deserializes as revision zero but does not match the
    // conditional save's explicit revision. Exercise a deterministic conflict.
    let rows = env.db.collection::<Record>("documentation_feedback");
    rows.update_one(doc! {"id":"report"}, doc! {"$unset":{"revision":""}})
        .await
        .unwrap();
    let args = json!({"feedback_id":"report"});
    let conflict = call(&server, &admin, CLAIM, args.clone())
        .await
        .unwrap_err();
    assert_eq!(conflict["code"], -32600);
    assert_eq!(
        events
            .count_documents(doc! {"feedback_id":"report","outcome":"conflict"})
            .await
            .unwrap(),
        1
    );
    rows.update_one(doc! {"id":"report"}, doc! {"$set":{"revision":0_i64}})
        .await
        .unwrap();

    // Reject a second requested event at the database, before the save.
    events
        .create_index(
            mongodb::IndexModel::builder()
                .keys(doc! {"outcome":1})
                .options(
                    mongodb::options::IndexOptions::builder()
                        .unique(true)
                        .build(),
                )
                .build(),
        )
        .await
        .unwrap();
    let error = call(&server, &admin, CLAIM, args).await.unwrap_err();
    assert_eq!(error["code"], -32603);
    assert_eq!(
        events
            .count_documents(doc! {"outcome":"unknown","feedback_id":"report"})
            .await
            .unwrap(),
        1
    );
    let item = repo.find_by_id("report").await.unwrap().unwrap();
    assert_eq!(item.status, DocumentationFeedbackStatus::Open);
    assert_eq!(item.revision, 0);
    assert_eq!(
        events
            .count_documents(doc! {"outcome":"applied"})
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn only_unbounded_machine_pats_keep_legacy_stale_reopening() {
    let env = TestEnv::start().await;
    let server = mcp_server(&env);
    let bounded = issue_pat(&env, "bounded", None, Some(vec!["public".into()]), None).await;
    let legacy = issue_pat(&env, "legacy", None, None, None).await;
    let mut stale = feedback("stale", "unknown");
    stale
        .claim("claimant", Utc::now() - Duration::days(30))
        .unwrap();
    env.documentation_feedback_repo.create(stale).await.unwrap();
    denied(&server, &bounded, REOPEN, json!({})).await;
    denied(&server, &legacy, LIST, json!({})).await;
    denied(&server, &legacy, CLAIM, json!({"feedback_id":"stale"})).await;
    let result = call(&server, &legacy, REOPEN, json!({})).await.unwrap();
    assert_eq!(result["reopened"], 1);
}

#[tokio::test]
async fn source_list_limits_counts_and_metadata_and_preserves_machine_admin() {
    let mut env = TestEnv::start().await;
    let agent = pat(&env, "agent", false).await;
    let legacy = issue_pat(&env, "legacy", None, None, None).await;
    let bounded = issue_pat(&env, "bounded", None, Some(vec!["public".into()]), None).await;
    let list = "list_sources";
    assert!(call(&mcp_server(&env), &legacy, list, json!({}))
        .await
        .is_err());
    env.app_state.features.sources = true;
    let server = mcp_server(&env);
    for (slug, source) in [
        ("one", "api"),
        ("two", "api"),
        ("three", "api/private"),
        ("four", "API"),
    ] {
        env.repo
            .create_or_update(document(slug, source))
            .await
            .unwrap();
    }
    let now = mongodb::bson::DateTime::now();
    for id in ["saved", "secret"] {
        env.db.collection::<Record>("document_sources").insert_one(doc!{
            "id":id, "display_name":id,"created_at":now,"updated_at":now,
            "maintainers":[{"email":"external@example.org"},{"lekton_user_id":"linked","email":"linked@example.org"}]
        }).await.unwrap();
    }
    denied(&server, &bounded, list, json!({})).await;
    set_grants(&env, vec![grant(Scope::Global)]).await;
    denied(&server, &agent, list, json!({})).await;
    let source = |scope| Grant {
        role: Role::SourceMaintainer,
        scope,
        expires_at: None,
    };
    set_grants(
        &env,
        vec![
            source(Scope::Source("api".into())),
            source(Scope::Source("saved".into())),
            Grant {
                expires_at: Some(Utc::now() - Duration::seconds(1)),
                ..source(Scope::Global)
            },
        ],
    )
    .await;
    let rows = call(&server, &agent, list, json!({})).await.unwrap();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["id"], "api");
    assert_eq!(rows[0]["document_count"], 2);
    assert_eq!(rows[0]["has_metadata"], false);
    assert_eq!(rows[1]["id"], "saved");
    assert_eq!(rows[1]["document_count"], 0);
    assert_eq!(rows[1]["maintainers"][0]["email"], "external@example.org");
    assert!(!rows.to_string().contains("linked"));
    set_grants(&env, vec![source(Scope::Global)]).await;
    let global = call(&server, &agent, list, json!({})).await.unwrap();
    assert_eq!(global.as_array().unwrap().len(), 5);
    assert!(!global.to_string().contains("linked"));
    set_grants(&env, vec![]).await;
    denied(&server, &agent, list, json!({})).await;
    let all = call(&server, &legacy, list, json!({})).await.unwrap();
    assert_eq!(all.as_array().unwrap().len(), 5);
    assert!(all.to_string().contains("linked"));
}

#[tokio::test]
async fn bounded_pats_never_exceed_their_grants_or_the_owners_current_rights() {
    let env = TestEnv::start().await;
    let server = mcp_server(&env);
    let rest = env.server_permissive();
    let owner = env.create_test_user("agent", "agent@test.com", false).await;
    env.create_test_user("root", "root@test.com", true).await;
    for doc in [document("guide", "mine"), document("other", "foreign")] {
        env.repo.create_or_update(doc).await.unwrap();
    }
    for item in [feedback("a", "guide"), feedback("b", "other")] {
        env.documentation_feedback_repo.create(item).await.unwrap();
    }
    let mine = Scope::Source("mine".into());
    let global = |role| Grant {
        role,
        ..grant(Scope::Global)
    };
    let pat = |id: &'static str, owner: Option<&str>, grants| {
        issue_pat(&env, id, owner.map(Into::into), None, Some(grants))
    };
    let create = |limits: Value| {
        rest.post("/api/v1/user/pats")
            .add_cookie(env.auth_cookie(&owner))
            .json(&json!({"name": "wide", "limits": limits}))
    };
    let platform_on_source = json!({"grants":[{"role":"platform_operator",
        "scope":{"type":"source","id":"mine"}}]});
    create(platform_on_source)
        .await
        .assert_status(axum::http::StatusCode::BAD_REQUEST);
    let created: Value = create(json!({"grants":[{"role":"feedback_manager",
        "scope":{"type":"global"}}]}))
    .await
    .json();
    let wide = created["raw_token"].as_str().unwrap().to_string();
    let listed: Value = rest
        .get("/api/v1/user/pats")
        .add_cookie(env.auth_cookie(&owner))
        .await
        .json();
    assert_eq!(
        listed[0]["limits"],
        json!({"grants":[{"role":"feedback_manager","scope":{"type":"global"},
            "expires_at":null}],"access_levels":null,"can_write":false})
    );
    let auditor = pat("auditor", Some("agent"), vec![global(Role::Auditor)]).await;
    let admin = pat("admin", Some("root"), vec![grant(mine.clone())]).await;
    let machine = pat("machine", None, vec![grant(mine.clone())]).await;
    let ids = |page: Value| {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let list = |token| call(&server, token, LIST, json!({"status":"all"}));

    // The owner holds the role on one source only: a wider token gets that.
    set_grants(&env, vec![grant(mine.clone())]).await;
    assert_eq!(ids(list(&wide).await.unwrap()), ["a"]);
    // A token without the permission gets nothing, whatever the owner holds.
    denied(&server, &auditor, LIST, json!({})).await;
    // Revoking the owner's role takes effect on the next call.
    set_grants(&env, vec![]).await;
    denied(&server, &wide, LIST, json!({})).await;
    // An administrator's bounded PAT is not an administrator.
    assert_eq!(ids(list(&admin).await.unwrap()), ["a"]);
    denied(
        &server,
        &admin,
        LIST,
        json!({"status":"all", "delivery_source_id":"foreign"}),
    )
    .await;
    // A bounded machine PAT holds only its grants and no legacy admin path.
    assert_eq!(ids(list(&machine).await.unwrap()), ["a"]);
    // Demoting the owner takes effect on the token's next call.
    env.db
        .collection::<Record>("users")
        .update_one(doc! {"id":"root"}, doc! {"$set":{"is_admin":false}})
        .await
        .unwrap();
    denied(&server, &admin, LIST, json!({})).await;
}

#[tokio::test]
async fn disabling_unlimited_pats_rejects_them_and_their_creation() {
    let mut env = TestEnv::start().await;
    env.app_state.allow_unlimited_pats = false;
    let server = mcp_server(&env);
    // The shared test router was built with the default; mount the route on this state.
    let rest = TestServer::new(
        Router::new()
            .route(
                "/api/v1/user/pats",
                axum::routing::post(lekton::api::pat::create_user_pat_handler),
            )
            .with_state(env.app_state.clone()),
    );
    let owner = env.create_test_user("agent", "agent@test.com", true).await;
    let legacy = issue_pat(&env, "legacy", Some("agent".into()), None, None).await;
    let machine = issue_pat(&env, "machine", None, None, None).await;
    let bounded = issue_pat(
        &env,
        "bounded",
        None,
        None,
        Some(vec![grant(Scope::Global)]),
    )
    .await;
    for token in [&legacy, &machine] {
        server
            .post("/mcp")
            .authorization_bearer(token)
            .add_header("accept", "application/json, text/event-stream")
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
            .await
            .assert_status(axum::http::StatusCode::UNAUTHORIZED);
    }
    call(&server, &bounded, LIST, json!({})).await.unwrap();

    let create = |body: Value| {
        rest.post("/api/v1/user/pats")
            .add_cookie(env.auth_cookie(&owner))
            .json(&body)
    };
    create(json!({"name": "laptop"}))
        .await
        .assert_status(axum::http::StatusCode::BAD_REQUEST);
    create(json!({"name": "laptop", "limits": {}}))
        .await
        .assert_status(axum::http::StatusCode::CREATED);
}

#[tokio::test]
async fn disabling_unlimited_pats_gives_them_limits_once() {
    let mut env = TestEnv::start().await;
    env.app_state.allow_unlimited_pats = false;
    let server = mcp_server(&env);
    env.create_test_user("agent", "agent@test.com", false).await;
    env.create_test_user("root", "root@test.com", true).await;
    set_grants(&env, vec![grant(Scope::Global)]).await;
    let user = issue_pat(&env, "user", Some("agent".into()), None, None).await;
    let admin = issue_pat(&env, "admin", Some("root".into()), None, None).await;
    let machine = issue_pat(&env, "machine", None, None, None).await;
    denied_unauthorized(&server, &user).await;

    let limit = || lekton::api::pat::limit_unlimited_pats(&env.app_state);
    assert_eq!(limit().await.unwrap(), 3);
    // The owner's grant, and the global roles for admin and machine tokens.
    for token in [&user, &admin, &machine] {
        call(&server, token, LIST, json!({})).await.unwrap();
    }
    let stored = env
        .service_token_repo
        .find_by_name("user")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.grants, Some(vec![grant(Scope::Global)]));
    assert!(stored.access_levels.is_none() && stored.can_write);
    let stored = env
        .service_token_repo
        .find_by_name("admin")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.grants.unwrap().len(), 5);

    // Converted tokens keep their limits: a later start changes nothing.
    assert_eq!(limit().await.unwrap(), 0);
    let applied = env
        .db
        .collection::<Record>("audit_events")
        .count_documents(doc! {"operation": "limit", "outcome": "applied", "channel": "system"})
        .await
        .unwrap();
    assert_eq!(applied, 3);
}

async fn denied_unauthorized(server: &TestServer, token: &str) {
    server
        .post("/mcp")
        .authorization_bearer(token)
        .add_header("accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .await
        .assert_status(axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn search_adds_reports_readable_through_feedback_read_to_own_reports() {
    let env = TestEnv::start().await;
    let server = mcp_server(&env);
    let agent = pat(&env, "agent", false).await;
    let admin = pat(&env, "admin", true).await;
    let mine = || vec![grant(Scope::Source("mine".into()))];
    let bounded = issue_pat(&env, "bounded", Some("agent".into()), None, Some(mine())).await;
    let machine = issue_pat(
        &env,
        "machine",
        None,
        Some(vec!["public".into()]),
        Some(mine()),
    )
    .await;
    for doc in [
        document("guide", "mine"),
        document("other", "foreign"),
        Document {
            access_level: "secret".into(),
            ..document("restricted", "mine")
        },
    ] {
        env.repo.create_or_update(doc).await.unwrap();
    }
    let at = |minutes| Utc::now() - Duration::minutes(minutes);
    let mut scoped = feedback("scoped", "guide");
    scoped.created_at = at(1);
    for slug in ["other", "restricted"] {
        scoped
            .related_resources
            .push(format!("lekton://docs/{slug}"));
    }
    scoped.related_feedback_ids = vec!["hidden".into()];
    let mut own = feedback("own", "other");
    own.created_by = "agent@test.com".into();
    own.created_at = at(2);
    let mut own_scoped = feedback("own-scoped", "guide");
    own_scoped.created_by = "agent@test.com".into();
    own_scoped.created_at = at(3);
    let mut hidden = feedback("hidden", "other");
    hidden.created_at = at(4);
    for report in [scoped, own, own_scoped, hidden] {
        env.documentation_feedback_repo
            .create(report)
            .await
            .unwrap();
    }
    let search = |token: String, args: Value| {
        let server = &server;
        async move { call(server, &token, SEARCH, args).await.unwrap() }
    };
    let ids = |found: &Value| -> Vec<String> {
        found
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().to_string())
            .collect()
    };
    let query = json!({"query":"Report"});

    // Without feedback.read, only the caller's own reports.
    for token in [&agent, &bounded] {
        let found = search(token.clone(), query.clone()).await;
        assert_eq!(ids(&found), ["own", "own-scoped"]);
    }

    // A source grant adds that source's reports, newest first, without
    // duplicates or references the caller cannot see.
    set_grants(&env, mine()).await;
    for token in [&agent, &bounded] {
        let found = search(token.clone(), query.clone()).await;
        assert_eq!(ids(&found), ["scoped", "own", "own-scoped"]);
        assert_eq!(
            found[0]["related_resources"],
            json!(["lekton://docs/guide"])
        );
        assert_eq!(found[0]["related_feedback_ids"], json!([]));
    }
    let found = search(agent.clone(), json!({"query":"Report","limit":1})).await;
    assert_eq!(ids(&found), ["scoped"]);
    // Matching a hidden reference would reveal it.
    let found = search(agent.clone(), json!({"query":"docs/restricted"})).await;
    assert_eq!(found, json!([]));

    // A machine token has no owner: its grants alone decide.
    let found = search(machine, query.clone()).await;
    assert_eq!(ids(&found), ["scoped", "own-scoped"]);

    // A token's own bounds still apply when its owner has a global grant.
    set_grants(&env, vec![grant(Scope::Global)]).await;
    let all = ["scoped", "own", "own-scoped", "hidden"];
    let found = search(agent.clone(), query.clone()).await;
    assert_eq!(ids(&found), all);
    assert!(!found.to_string().contains("restricted"));
    let found = search(bounded, query.clone()).await;
    assert_eq!(ids(&found), ["scoped", "own", "own-scoped"]);

    set_grants(&env, vec![]).await;
    let found = search(agent, query.clone()).await;
    assert_eq!(ids(&found), ["own", "own-scoped"]);
    let found = search(admin, query).await;
    assert_eq!(ids(&found), all);
    assert!(found.to_string().contains("restricted"));
}
