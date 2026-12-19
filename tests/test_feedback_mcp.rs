mod common;

use axum::{middleware, Router};
use axum_test::TestServer;
use chrono::{Duration, Utc};
use common::TestEnv;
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
use lekton::mcp::server::LektonMcpServer;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, tower::StreamableHttpService, StreamableHttpServerConfig,
};
use serde_json::{json, Value};

const LIST: &str = "list_documentation_feedback";
const REOPEN: &str = "reopen_stale_documentation_claims";

/// Exercise the HTTP transport and PAT middleware on every call, including
/// calls made with the same token after the user's grants have changed.
fn mcp_server(env: &TestEnv) -> TestServer {
    let state = &env.app_state;
    let server = LektonMcpServer::new(
        state.document_repo.clone(),
        state.schema_repo.clone(),
        state.prompt_repo.clone(),
        state.user_prompt_preference_repo.clone(),
        state.documentation_feedback_repo.clone(),
        state.document_source_repo.clone(),
        state.storage_client.clone(),
        PermissionGuard::from_state(state),
        None,
        None,
        state.features,
    );
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        LocalSessionManager::default().into(),
        StreamableHttpServerConfig::default()
            .disable_allowed_hosts()
            .with_stateful_mode(false)
            .with_json_response(true),
    );
    let auth = McpAuthState {
        service_token_repo: state.service_token_repo.clone(),
        user_repo: state.user_repo.clone(),
    };
    TestServer::new(
        Router::new()
            .nest_service("/mcp", service)
            .layer(middleware::from_fn_with_state(auth, pat_auth_middleware)),
    )
}

async fn pat(env: &TestEnv, id: &str, admin: bool) -> String {
    env.create_test_user(id, &format!("{id}@test.com"), admin)
        .await;
    issue_pat(env, id, Some(id.into()), None).await
}

async fn issue_pat(
    env: &TestEnv,
    id: &str,
    user_id: Option<String>,
    access_levels: Option<Vec<String>>,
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
            created_by: id.into(),
            created_at: Utc::now(),
            last_used_at: None,
            is_active: true,
        })
        .await
        .unwrap();
    raw
}

async fn call(server: &TestServer, token: &str, name: &str, args: Value) -> Result<Value, Value> {
    let reply: Value = server
        .post("/mcp")
        .authorization_bearer(token)
        .add_header("accept", "application/json, text/event-stream")
        .json(&json!({"jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":name, "arguments":args}}))
        .await
        .json();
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

fn document(slug: &str, source: &str) -> Document {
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
    let search = call(
        &server,
        &agent,
        "search_documentation_feedback",
        json!({"query":"Report"}),
    )
    .await
    .unwrap();
    assert_eq!(search.as_array().unwrap().len(), 1);
    assert_eq!(search[0]["id"], "own");
    set_grants(&env, vec![]).await;
    denied(&server, &agent, LIST, json!({})).await;
    denied(&server, &agent, REOPEN, json!({})).await;
    let all = call(&server, &admin, LIST, json!({"status":"all"}))
        .await
        .unwrap();
    assert_eq!(all["total"], 3);
    assert!(all.to_string().contains("docs/restricted.md"));
}
