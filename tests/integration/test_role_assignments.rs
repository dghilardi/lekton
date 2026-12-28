use crate::common;

use axum::{
    body::Body,
    extract::State,
    http::{Request, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Router,
};
use axum_test::multipart::MultipartForm;
use lekton::app::AppState;
use lekton::auth::authorization::{Grant, Role, Scope};
use lekton::server::auth_fns::{GetNavigationHints, NavigationHints};
use lekton::server::nav::GetNavigationOrder;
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

#[tokio::test]
async fn super_admin_demotion_revokes_web_and_rest_access_with_the_same_session() {
    let env = common::TestEnv::start().await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let cookie = env.auth_cookie(&admin);
    let assets_path = "/api/v1/assets";
    let upload_path = "/api/v1/document-upload/asset";
    let summary_path = "/api/v1/document-upload/summary";
    let feedback_path = "/api/v1/admin/rag/feedback";
    let mut state = env.app_state.clone();
    state.features.document_upload = true;
    let server = axum_test::TestServer::new(
        Router::new()
            .route(GetNavigationOrder::PATH, post(server_fn))
            .route(assets_path, get(lekton::api::assets::list_assets_handler))
            .route(
                upload_path,
                post(lekton::api::assets::admin_upload_asset_handler),
            )
            .route(
                summary_path,
                get(lekton::api::document_upload::summary_stream_handler),
            )
            .route(
                feedback_path,
                get(lekton::api::rag::admin_list_feedback_handler),
            )
            .with_state(state),
    );
    let navigation = || {
        server
            .post(GetNavigationOrder::PATH)
            .form(&GetNavigationOrder {})
            .add_cookie(cookie.clone())
    };
    let assets = || server.get(assets_path).add_cookie(cookie.clone());
    let upload = || {
        server
            .post(upload_path)
            .multipart(MultipartForm::new().add_text("metadata", "no attachment"))
            .add_cookie(cookie.clone())
    };
    let summary = || {
        server
            .get(summary_path)
            .add_query_param("asset_key", "test.pdf")
            .add_cookie(cookie.clone())
    };
    let feedback = || server.get(feedback_path).add_cookie(cookie.clone());

    navigation().await.assert_status_ok();
    assets().await.assert_status_ok();
    upload().await.assert_status(StatusCode::BAD_REQUEST);
    summary().await.assert_status(StatusCode::BAD_REQUEST);
    feedback().await.assert_status(StatusCode::BAD_REQUEST);

    use mongodb::bson::{doc, Document};
    let update = env
        .db
        .collection::<Document>("users")
        .update_one(
            doc! {"id": &admin.user_id},
            doc! {"$set": {"is_admin": false}},
        )
        .await
        .unwrap();
    assert_eq!(update.modified_count, 1);

    let rejected = navigation().await;
    assert!(!rejected.status_code().is_success());
    assert!(rejected.text().contains("Admin privileges required"));
    assets().await.assert_status(StatusCode::FORBIDDEN);
    upload().await.assert_status(StatusCode::FORBIDDEN);
    summary().await.assert_status(StatusCode::FORBIDDEN);
    feedback().await.assert_status(StatusCode::FORBIDDEN);

    assert!(env
        .app_state
        .role_repo
        .replace_for_user(
            &admin.user_id,
            0,
            vec![Grant {
                role: Role::ContentManager,
                scope: Scope::Global,
                expires_at: None,
            }],
        )
        .await
        .unwrap());
    upload().await.assert_status(StatusCode::BAD_REQUEST);
    summary().await.assert_status(StatusCode::BAD_REQUEST);
    assets().await.assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn role_audit_rechecks_global_access_and_paginates_tied_timestamps() {
    use lekton::auth::authorization::Permission;
    use lekton::db::audit_repository::{AuditEvent, AuditPage, Outcome};
    use lekton::server::audit::ListRoleAudit;

    let env = common::TestEnv::start().await;
    lekton::db::migrations::build_plan()
        .run(env.db.clone())
        .await
        .unwrap();
    let user = env
        .create_test_user("reader", "reader@test.com", false)
        .await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let server = axum_test::TestServer::new(
        Router::new()
            .route(ListRoleAudit::PATH, post(server_fn))
            .with_state(env.app_state.clone()),
    );
    let query = |before, request_id| {
        server.post(ListRoleAudit::PATH).form(&ListRoleAudit {
            actor_id: Some("admin".into()),
            target_user_id: Some("staff".into()),
            request_id,
            before,
        })
    };
    let ts = chrono::Utc::now();
    for i in 0..28 {
        env.app_state
            .audit_repo
            .append(AuditEvent {
                timestamp: ts,
                request_id: format!("req-{i}"),
                actor_id: if i == 26 { "other" } else { "admin" }.into(),
                channel: "rest".into(),
                action: Permission::UsersAssignRoles,
                target_user_id: if i == 27 { "other" } else { "staff" }.into(),
                outcome: Outcome::Denied,
                change: None,
            })
            .await
            .unwrap();
    }
    let cookie = env.auth_cookie(&user);
    let read = |before| query(before, None).add_cookie(cookie.clone());
    assert!(!query(None, None).await.status_code().is_success());
    assert!(!read(None).await.status_code().is_success());
    let assign = |rev, scope| {
        env.app_state.role_repo.replace_for_user(
            "reader",
            rev,
            vec![Grant {
                role: Role::Auditor,
                scope,
                expires_at: None,
            }],
        )
    };
    assert!(assign(0, Scope::Source("alpha".into())).await.is_err());
    env.seed_source_auditor("reader", "alpha", "2099-12-02T00:00:00Z")
        .await;
    assert!(!read(None).await.status_code().is_success());
    assert!(assign(1, Scope::Global).await.unwrap());
    let page = read(None).await.json::<AuditPage>();
    assert_eq!(page.events.len(), 25);
    let next = page.next.unwrap();
    let last = read(Some(next.clone())).await.json::<AuditPage>();
    assert_eq!(last.events.len(), 1);
    assert!(last.next.is_none());
    let ids = page
        .events
        .iter()
        .chain(&last.events)
        .map(|e| e.request_id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids, (0..26).map(|i| format!("req-{i}")).collect());
    read(Some("invalid".into()))
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    assert!(env
        .app_state
        .role_repo
        .replace_for_user("reader", 2, vec![])
        .await
        .unwrap());
    assert!(!read(Some(next)).await.status_code().is_success());
    let admin_page = query(None, Some("req-4".into()))
        .add_cookie(env.auth_cookie(&admin))
        .await
        .json::<AuditPage>();
    assert_eq!(admin_page.events.len(), 1);
    assert_eq!(admin_page.events[0].request_id, "req-4");
}

#[tokio::test]
async fn web_catalog_deletions_recheck_admin_and_record_the_channel() {
    use lekton::server::access_levels::DeleteAdminAccessLevel;
    use mongodb::bson::{doc, Document};
    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let mut stale = env
        .create_test_user("demoted", "demoted@test.com", false)
        .await;
    stale.is_admin = true;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let server = axum_test::TestServer::new(
        Router::new()
            .route(DeleteAdminAccessLevel::PATH, post(server_fn))
            .with_state(env.app_state.clone()),
    );
    let delete = |user| {
        server
            .post(DeleteAdminAccessLevel::PATH)
            .form(&DeleteAdminAccessLevel {
                name: "architect".into(),
            })
            .add_cookie(env.auth_cookie(user))
    };
    assert!(!delete(&stale).await.status_code().is_success());
    assert!(env.access_level_repo.exists("architect").await.unwrap());
    delete(&admin).await.assert_status_ok();
    assert!(!env.access_level_repo.exists("architect").await.unwrap());
    let events = env.db.collection::<Document>("audit_events");
    for (actor, outcome) in [("demoted", "denied"), ("admin", "applied")] {
        assert_eq!(events.count_documents(doc! {"actor_id":actor,"outcome":outcome,"channel":"web","target_level":"architect","operation":"delete"}).await.unwrap(),1);
    }
}

#[tokio::test]
async fn delegated_web_assignments_support_empty_sets_and_live_revocation() {
    use lekton::server::users::SetAdminUserAccessLevels;
    use mongodb::bson::{doc, Document};
    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let actor = env.create_test_user("ops", "ops@test.com", false).await;
    env.create_test_user("staff", "staff@test.com", false).await;
    let roles = &env.app_state.role_repo;
    let grant = Grant {
        role: Role::AccessAdministrator,
        scope: Scope::AccessLevel("internal".into()),
        expires_at: None,
    };
    assert!(roles.replace_for_user("ops", 0, vec![grant]).await.unwrap());
    let server = axum_test::TestServer::new(
        Router::new()
            .route(SetAdminUserAccessLevels::PATH, post(server_fn))
            .with_state(env.app_state.clone()),
    );
    let web = |extra: &str| {
        server
            .post(SetAdminUserAccessLevels::PATH)
            .add_cookie(env.auth_cookie(&actor))
            .text(format!(
                "user_id=staff&can_write=false&can_read_draft=false&can_write_draft=false{extra}"
            ))
            .content_type("application/x-www-form-urlencoded")
    };
    web("&assigned[0]=internal").await.assert_status_ok();
    assert!(!web("&assigned[0]=developer")
        .await
        .status_code()
        .is_success());
    web("").await.assert_status_ok();
    assert!(env
        .app_state
        .user_repo
        .find_user_by_id("staff")
        .await
        .unwrap()
        .unwrap()
        .assigned_access_levels
        .is_empty());
    assert!(roles.replace_for_user("ops", 1, vec![]).await.unwrap());
    assert!(!web("&assigned[0]=internal")
        .await
        .status_code()
        .is_success());
    assert_eq!(
        env.db
            .collection::<Document>("audit_events")
            .count_documents(doc! {
                "actor_id":"ops", "channel":"web","action":"users.manage_access","outcome":"applied"
            })
            .await
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn global_audit_follows_requests_across_actions_and_rechecks_every_page() {
    use lekton::db::audit_repository::{AuditDetails, AuditKind, AuditPage, AuditRecord, Outcome};
    use lekton::server::audit::ListAudit;
    use mongodb::bson::{doc, Document};
    use serde_json::json;

    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let reader = env
        .create_test_user("reader", "reader@test.com", false)
        .await;
    let ops = env.create_test_user("ops", "ops@test.com", false).await;
    let roles = &env.app_state.role_repo;
    let grant = |role, scope| Grant {
        role,
        scope,
        expires_at: None,
    };
    assert!(roles
        .replace_for_user(
            "ops",
            0,
            vec![grant(
                Role::AccessAdministrator,
                Scope::AccessLevel("internal".into())
            )]
        )
        .await
        .unwrap());
    let rest = env.server_permissive();
    rest.post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&ops))
        .json(&json!({"name":"infra","label":"Private label","description":"Private details"}))
        .await
        .assert_status(StatusCode::CREATED);
    rest.put("/api/v1/admin/users/reader/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"assigned_access_levels":["infra"],"can_write":true}))
        .await
        .assert_status_ok();
    let server = axum_test::TestServer::new(
        Router::new()
            .route(ListAudit::PATH, post(server_fn))
            .with_state(env.app_state.clone()),
    );
    let query = |kind, actor_id, target_user_id, target_level, request_id, before| {
        server.post(ListAudit::PATH).form(&ListAudit {
            kind,
            actor_id,
            target_user_id,
            target_level,
            request_id,
            before,
        })
    };
    let all = |before| query(None, None, None, None, None, before);
    let cookie = env.auth_cookie(&reader);
    assert!(!all(None).await.status_code().is_success());
    let read = |before| all(before).add_cookie(cookie.clone());
    assert!(!read(None).await.status_code().is_success());
    env.seed_source_auditor("reader", "infra", "2099-12-02T00:00:00Z")
        .await;
    assert!(!read(None).await.status_code().is_success());
    assert!(roles
        .replace_for_user("reader", 1, vec![grant(Role::Auditor, Scope::Global)])
        .await
        .unwrap());
    let rows = env.db.collection::<Document>("audit_events");
    rows.insert_one(doc! {"action":"other","timestamp":bson::DateTime::now(),"secret":"hidden"})
        .await
        .unwrap();
    let response = read(None).await;
    response.assert_status_ok();
    assert!(!response.text().contains("Private"));
    let page = response.json::<AuditPage<AuditRecord>>();
    assert_eq!(page.events.len(), 6);
    let catalog = query(
        Some(AuditKind::Catalog),
        Some("ops".into()),
        None,
        Some("infra".into()),
        None,
        None,
    )
    .add_cookie(cookie.clone())
    .await
    .json::<AuditPage<AuditRecord>>();
    assert_eq!(catalog.events.len(), 2);
    assert!(catalog.events.iter().any(|e| matches!(&e.details,AuditDetails::Catalog {change:Some(c),..} if c.before.is_none() && c.after==Some(vec![]))));
    // Emails find the same events as IDs, in any case, and users have a name.
    let by_email = query(
        Some(AuditKind::UserAccess),
        Some("Admin@test.com".into()),
        Some("reader@test.com".into()),
        None,
        None,
        None,
    )
    .add_cookie(cookie.clone())
    .await
    .json::<lekton::server::audit::AuditLog>();
    assert_eq!(by_email.page.events.len(), 2);
    assert!(by_email.people["admin"].contains("admin@test.com"));
    assert!(by_email.people["reader"].contains("reader@test.com"));
    assert!(!by_email.people.contains_key("ops"));
    let id = catalog.events[0].request_id.clone();
    let linked = query(None, None, None, None, Some(id), None)
        .add_cookie(cookie.clone())
        .await
        .json::<AuditPage<AuditRecord>>();
    assert_eq!(linked.events.len(), 4);
    assert!(linked.events.iter().any(
        |e| matches!(&e.details,AuditDetails::Roles {change:Some(c),..} if c.after.revision==2)
    ));
    let user = query(
        Some(AuditKind::UserAccess),
        None,
        Some("reader".into()),
        None,
        None,
        None,
    )
    .add_cookie(env.auth_cookie(&admin))
    .await
    .json::<AuditPage<AuditRecord>>();
    assert_eq!(user.events.len(), 2);
    assert!(user.events.iter().any(
        |e| matches!(&e.details, AuditDetails::UserAccess {change:Some(c),..}
        if c.after.can_write && !c.before.can_write && c.after.assigned_access_levels==["infra"])
    ));
    assert!(query(None, None, None, Some("inf".into()), None, None)
        .add_cookie(cookie.clone())
        .await
        .json::<AuditPage<AuditRecord>>()
        .events
        .is_empty());
    read(Some("invalid".into()))
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    let time = bson::DateTime::now();
    for i in 0..21 {
        rows.insert_one(doc!{"action":if i%2==0 {"users.manage_access"} else {"users.assign_roles"},
            "timestamp":time,"actor_id":"admin","target_user_id":"reader","channel":"rest","request_id":format!("denied-{i}"),"outcome":"denied"}).await.unwrap();
    }
    let first = read(None).await.json::<AuditPage<AuditRecord>>();
    assert_eq!(first.events.len(), 25);
    assert_eq!(
        first
            .events
            .iter()
            .filter(|e| e.outcome == Outcome::Denied)
            .count(),
        21
    );
    let next = first.next.unwrap();
    let last = read(Some(next.clone()))
        .await
        .json::<AuditPage<AuditRecord>>();
    assert_eq!(last.events.len(), 2);
    assert!(last.next.is_none());
    assert!(roles.replace_for_user("reader", 2, vec![]).await.unwrap());
    assert!(!read(Some(next)).await.status_code().is_success());
}
