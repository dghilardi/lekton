use crate::common;

use axum::http::StatusCode;
use futures::TryStreamExt;
use mongodb::bson::{doc, Document};
use serde_json::{json, Value};

#[tokio::test]
async fn role_changes_require_another_admin_and_leave_an_audit_trail() {
    let env = common::TestEnv::start().await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let user = env.create_test_user("staff", "staff@test.com", false).await;
    let server = env.server_permissive();
    let path = "/api/v1/admin/users/staff/roles";
    let update = json!({"revision": 0, "grants": [{
        "role": "platform_operator", "scope": {"type": "global"}
    }]});
    server
        .get(path)
        .await
        .assert_status(StatusCode::UNAUTHORIZED);
    server
        .put(path)
        .add_cookie(env.auth_cookie(&user))
        .json(&update)
        .await
        .assert_status(StatusCode::FORBIDDEN);
    let put = |path: &str, body: &Value| {
        server
            .put(path)
            .add_cookie(env.auth_cookie(&admin))
            .json(body)
    };
    put("/api/v1/admin/users/admin/roles", &update)
        .await
        .assert_status(StatusCode::FORBIDDEN);
    put(path, &update)
        .await
        .assert_status(StatusCode::NO_CONTENT);
    put(path, &update).await.assert_status(StatusCode::CONFLICT);
    let current: Value = server
        .get(path)
        .add_cookie(env.auth_cookie(&admin))
        .await
        .json();
    assert_eq!(current["revision"], 1);
    assert_eq!(current["grants"][0]["role"], "platform_operator");
    put(path, &json!({"revision": 1, "grants": []}))
        .await
        .assert_status(StatusCode::NO_CONTENT);

    let events = env.db.collection::<Document>("audit_events");
    assert_eq!(
        events
            .count_documents(doc! {"outcome": "denied"})
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        events
            .count_documents(doc! {"outcome": "conflict"})
            .await
            .unwrap(),
        1
    );
    let request = events
        .find_one(doc! {
            "actor_id": "admin", "target_user_id": "staff",
            "action": "users.assign_roles", "outcome": "requested",
            "change.before.revision": 1, "change.after.grants": []
        })
        .await
        .unwrap()
        .unwrap();
    let correlation = request.get_str("request_id").unwrap();
    assert_eq!(
        events
            .count_documents(doc! {
                "outcome": "applied", "request_id": correlation,
            })
            .await
            .unwrap(),
        1
    );
    assert!(request.get_datetime("timestamp").is_ok());
    assert!(!request.to_string().contains("@test.com"));
}

struct BrokenAudit;

#[async_trait::async_trait]
impl lekton::db::audit_repository::AuditRepository for BrokenAudit {
    async fn history(
        &self,
        _: lekton::db::audit_repository::AuditFilter,
        _: Option<String>,
    ) -> Result<
        lekton::db::audit_repository::AuditPage<lekton::db::audit_repository::AuditRecord>,
        lekton::error::AppError,
    > {
        unreachable!("role writes must not read audit history")
    }

    async fn role_history(
        &self,
        _: Option<String>,
        _: Option<String>,
        _: Option<String>,
        _: Option<String>,
    ) -> Result<lekton::db::audit_repository::AuditPage, lekton::error::AppError> {
        unreachable!("role writes must not read audit history")
    }

    async fn append_access(
        &self,
        _: lekton::db::audit_repository::AccessEvent,
    ) -> Result<(), lekton::error::AppError> {
        Err(lekton::error::AppError::Database(
            "audit unavailable".into(),
        ))
    }

    async fn append(
        &self,
        _: lekton::db::audit_repository::AuditEvent,
    ) -> Result<(), lekton::error::AppError> {
        Err(lekton::error::AppError::Database(
            "audit unavailable".into(),
        ))
    }
}

#[tokio::test]
async fn role_writes_fail_closed_if_the_audit_request_cannot_be_recorded() {
    let env = common::TestEnv::start().await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    env.create_test_user("staff", "staff@test.com", false).await;
    let mut state = env.app_state.clone();
    state.audit_repo = std::sync::Arc::new(BrokenAudit);
    let server = axum_test::TestServer::new(
        axum::Router::new()
            .route(
                "/roles/{user_id}",
                axum::routing::put(lekton::api::roles::put_roles),
            )
            .route(
                "/levels",
                axum::routing::post(lekton::api::admin::create_access_level_handler),
            )
            .route(
                "/access/{id}",
                axum::routing::put(lekton::api::admin::set_user_access_levels_handler),
            )
            .with_state(state),
    );
    server
        .post("/levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"name":"blocked","label":"Test","description":""}))
        .await
        .assert_status(StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!env.access_level_repo.exists("blocked").await.unwrap());
    server
        .put("/access/staff")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"assigned_access_levels":[], "can_write":true}))
        .await
        .assert_status(StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        !env.app_state
            .user_repo
            .find_user_by_id("staff")
            .await
            .unwrap()
            .unwrap()
            .can_write
    );
    server
        .put("/roles/staff")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"revision": 0, "grants": [{
            "role": "platform_operator", "scope": {"type": "global"}
        }]}))
        .await
        .assert_status(StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        env.app_state
            .role_repo
            .for_user("staff")
            .await
            .unwrap()
            .revision,
        0
    );
}

#[tokio::test]
async fn access_delegation_requires_an_exact_existing_non_system_level() {
    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    env.create_test_user("staff", "staff@test.com", false).await;
    let server = env.server_permissive();
    let path = "/api/v1/admin/users/staff/roles";
    let put = |scope: Value| {
        server
            .put(path)
            .add_cookie(env.auth_cookie(&admin))
            .json(&json!({"revision":0, "grants":[{"role":"access_administrator","scope":scope}]}))
    };
    for scope in [
        json!({"type":"global"}),
        json!({"type":"source","id":"developer"}),
        json!({"type":"access_level","id":"public"}),
        json!({"type":"access_level","id":"missing"}),
    ] {
        put(scope).await.assert_status(StatusCode::BAD_REQUEST);
    }
    let level = json!({"type":"access_level","id":"developer"});
    put(level.clone())
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let response: Value = server
        .get(path)
        .add_cookie(env.auth_cookie(&admin))
        .await
        .json();
    assert_eq!(response["grants"][0]["scope"], level);
}

#[tokio::test]
async fn delegated_creation_is_empty_audited_and_cannot_outlive_the_grant() {
    use lekton::auth::authorization::{Grant, Role, Scope};
    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let actor = env.create_test_user("ops", "ops@test.com", false).await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    env.create_test_user("staff", "staff@test.com", false).await;
    let server = env.server_permissive();
    let roles = &env.app_state.role_repo;
    let grant = Grant {
        role: Role::AccessAdministrator,
        scope: Scope::AccessLevel("internal".into()),
        expires_at: Some(chrono::Utc::now() + chrono::Duration::hours(2)),
    };
    assert!(roles
        .replace_for_user("ops", 0, vec![grant.clone()])
        .await
        .unwrap());
    let create = |name: &str, parents: Value| {
        server
            .post("/api/v1/admin/access-levels")
            .add_cookie(env.auth_cookie(&actor))
            .json(&json!({"name":name,"label":"New","description":"","inherits_from":parents}))
    };
    create("docs", json!(["internal"]))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    create("public", json!([]))
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    let response = create("docs", json!([])).await;
    response.assert_status(StatusCode::CREATED);
    let body: Value = response.json();
    let name = body["name"].as_str().unwrap();
    assert_eq!(name, "docs");
    assert_eq!(body["inherits_from"], json!([]));
    let current = roles.for_user("ops").await.unwrap();
    assert_eq!(current.revision, 2);
    assert_eq!(current.grants.len(), 2);
    assert_eq!(current.grants[1].scope, Scope::AccessLevel(name.into()));
    assert_eq!(current.grants[1].expires_at, current.grants[0].expires_at);
    let events = env.db.collection::<Document>("audit_events");
    let created = events
        .find_one(doc! {"target_level":name, "outcome":"applied"})
        .await
        .unwrap()
        .unwrap();
    assert_eq!(events.count_documents(doc!{"request_id":created.get_str("request_id").unwrap(),"action":"users.assign_roles","target_user_id":"ops","outcome":"applied"}).await.unwrap(),1);
    let assign = || {
        server
            .put("/api/v1/admin/users/staff/access-levels")
            .add_cookie(env.auth_cookie(&actor))
            .json(&json!({"assigned_access_levels":[name]}))
    };
    assign().await.assert_status_ok();
    server
        .put("/api/v1/admin/users/ops/roles")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"revision":2,"grants":[]}))
        .await
        .assert_status(StatusCode::NO_CONTENT);
    create("more", json!([]))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    server
        .put("/api/v1/admin/users/staff/access-levels")
        .add_cookie(env.auth_cookie(&actor))
        .json(&json!({"assigned_access_levels":[]}))
        .await
        .assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn levels_are_deleted_only_when_unused_and_never_reclaimed_by_delegates() {
    use lekton::auth::authorization::{Grant, Role, Scope};
    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let actor = env.create_test_user("ops", "ops@test.com", false).await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    env.create_test_user("staff", "staff@test.com", false).await;
    let server = env.server_permissive();
    let roles = &env.app_state.role_repo;
    let grant = Grant {
        role: Role::AccessAdministrator,
        scope: Scope::AccessLevel("internal".into()),
        expires_at: None,
    };
    assert!(roles.replace_for_user("ops", 0, vec![grant]).await.unwrap());
    let create = |user, name: &str| {
        server
            .post("/api/v1/admin/access-levels")
            .add_cookie(env.auth_cookie(user))
            .json(&json!({"name":name,"label":name,"description":"","inherits_from":[]}))
    };
    let delete = |user, name: &str| {
        server
            .delete(&format!("/api/v1/admin/access-levels/{name}"))
            .add_cookie(env.auth_cookie(user))
    };
    let assign = |levels: Value| {
        server
            .put("/api/v1/admin/users/staff/access-levels")
            .add_cookie(env.auth_cookie(&actor))
            .json(&json!({ "assigned_access_levels": levels }))
    };

    // A delegate deletes a mistaken level while it is unused, and its grant goes too.
    create(&actor, "portal")
        .await
        .assert_status(StatusCode::CREATED);
    assign(json!(["portal"])).await.assert_status_ok();
    delete(&actor, "portal")
        .await
        .assert_status(StatusCode::CONFLICT);
    assign(json!([])).await.assert_status_ok();
    delete(&actor, "portal")
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let current = roles.for_user("ops").await.unwrap();
    assert_eq!(current.grants.len(), 1);
    assert!(roles
        .holders(&Scope::AccessLevel("portal".into()))
        .await
        .unwrap()
        .is_empty());
    let events = env.db.collection::<Document>("audit_events");
    let deleted = events
        .find_one(doc! {"target_level":"portal", "operation":"delete", "outcome":"applied"})
        .await
        .unwrap()
        .unwrap();
    let request_id = deleted.get_str("request_id").unwrap();
    assert_eq!(
        events
            .count_documents(doc! {"request_id":request_id, "action":"users.assign_roles", "target_user_id":"ops", "outcome":"applied"})
            .await
            .unwrap(),
        1
    );
    // Uncontrolled and system levels stay out of reach; used ones stay put.
    for name in ["developer", "public"] {
        delete(&actor, name)
            .await
            .assert_status(StatusCode::FORBIDDEN);
    }
    delete(&actor, "internal")
        .await
        .assert_status(StatusCode::CONFLICT);

    // A name still used by old records is reserved for Super Admins.
    env.db
        .collection::<Document>("documents")
        .insert_one(doc! {"slug":"legacy-doc", "access_level":"legacy"})
        .await
        .unwrap();
    let response = create(&actor, "legacy").await;
    response.assert_status(StatusCode::CONFLICT);
    assert!(response.text().contains("documents"));
    create(&actor, "portal")
        .await
        .assert_status(StatusCode::CREATED);
    create(&admin, "legacy")
        .await
        .assert_status(StatusCode::CREATED);
    delete(&admin, "legacy")
        .await
        .assert_status(StatusCode::CONFLICT);
    assert!(env.access_level_repo.exists("legacy").await.unwrap());
}

#[tokio::test]
async fn refusals_are_recorded_without_storing_implausible_targets() {
    use lekton::db::audit_repository::AuditFilter;
    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let user = env.create_test_user("staff", "staff@test.com", false).await;
    let server = env.server_permissive();
    let long = "a".repeat(257);
    let roles = json!({"revision": 0, "grants": []});
    let access = json!({"assigned_access_levels": [], "can_write": false});
    let level = json!({"label": "x", "description": ""});
    let put = |path: String, body: &Value, status| {
        let request = server
            .put(&path)
            .add_cookie(env.auth_cookie(&user))
            .json(body);
        async move {
            request.await.assert_status(status);
        }
    };
    for id in [long.as_str(), "x%0Ax", "missing"] {
        let denied = StatusCode::FORBIDDEN;
        put(format!("/api/v1/admin/users/{id}/roles"), &roles, denied).await;
        put(
            format!("/api/v1/admin/users/{id}/access-levels"),
            &access,
            denied,
        )
        .await;
        put(format!("/api/v1/admin/access-levels/{id}"), &level, denied).await;
        // An administrator's failed request is recorded the same way.
        server
            .put(&format!("/api/v1/admin/users/{id}/roles"))
            .add_cookie(env.auth_cookie(&admin))
            .json(&roles)
            .await
            .assert_status(StatusCode::NOT_FOUND);
    }
    server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"name": long, "label": "x", "description": ""}))
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    // An unknown parent is refused before the requested change is stored.
    let parent = "unknown-parent\nx";
    server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"name": "ok", "label": "x", "description": "", "inherits_from": [parent]}))
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    server
        .put("/api/v1/admin/access-levels/developer")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"label": "x", "description": "", "inherits_from": [parent]}))
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    let events = env.db.collection::<Document>("audit_events");
    let stored: Vec<Document> = events
        .find(doc! {})
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert!(!serde_json::to_string(&stored)
        .unwrap()
        .contains("unknown-parent"));
    for (filter, count) in [
        (
            doc! {"target_user_id":"(invalid)", "action":"users.assign_roles", "outcome":"denied"},
            2,
        ),
        (
            doc! {"target_user_id":"(invalid)", "action":"users.assign_roles", "outcome":"rejected"},
            2,
        ),
        (
            doc! {"target_user_id":"(invalid)", "action":"users.manage_access"},
            2,
        ),
        (
            doc! {"target_level":"(invalid)", "operation":"update", "outcome":"denied"},
            2,
        ),
        (
            doc! {"target_level":"(invalid)", "operation":"create", "outcome":"rejected"},
            1,
        ),
        // A plausible ID stays exact, even when nothing has it.
        (doc! {"target_user_id":"missing"}, 3),
        (doc! {"target_level":"missing"}, 1),
        (doc! {"target_level":"ok", "outcome":"rejected"}, 1),
        (doc! {"target_level":"developer", "outcome":"rejected"}, 1),
        (doc! {}, 15),
    ] {
        assert_eq!(
            events.count_documents(filter.clone()).await.unwrap(),
            count,
            "{filter}"
        );
    }
    let filter = AuditFilter {
        target_user_id: Some("(invalid)".into()),
        ..Default::default()
    };
    let page = env.app_state.audit_repo.history(filter, None).await;
    assert_eq!(page.unwrap().events.len(), 6);
}

#[tokio::test]
async fn new_source_auditors_are_refused_and_existing_ones_do_not_block_other_changes() {
    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    env.create_test_user("staff", "staff@test.com", false).await;
    env.create_test_user("new", "new@test.com", false).await;
    // Expired, with more precision than a BSON date keeps.
    env.seed_source_auditor("staff", "alpha", "2020-12-02T00:00:00.123456789Z")
        .await;
    let server = env.server_permissive();
    let put = |user: &str, revision: i64, grants: Value| {
        server
            .put(&format!("/api/v1/admin/users/{user}/roles"))
            .add_cookie(env.auth_cookie(&admin))
            .json(&json!({"revision": revision, "grants": grants}))
    };
    let get = || async {
        server
            .get("/api/v1/admin/users/staff/roles")
            .add_cookie(env.auth_cookie(&admin))
            .await
            .json::<Value>()
    };
    let auditor = |source: &str| json!({"role":"auditor", "scope":{"type":"source","id":source}, "expires_at":null});
    let operator = json!({"role":"platform_operator", "scope":{"type":"global"}});

    put("new", 0, json!([auditor("alpha")]))
        .await
        .assert_status(StatusCode::BAD_REQUEST);
    server
        .post("/api/v1/user/pats")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"name":"agent", "limits":{
            "grants":[auditor("alpha")], "access_levels":[], "can_write":false
        }}))
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    // The stored grant can be sent back unchanged with another change.
    let stored = get().await["grants"][0].clone();
    put("staff", 1, json!([stored, operator]))
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let current = get().await;
    assert_eq!(current["revision"], 2);
    assert_eq!(current["grants"][0], stored);
    assert_eq!(current["grants"][1]["role"], "platform_operator");

    // It cannot be altered, repeated or joined by another one.
    for grants in [
        json!([auditor("alpha")]),
        json!([stored, stored]),
        json!([stored, auditor("beta")]),
    ] {
        put("staff", 2, grants)
            .await
            .assert_status(StatusCode::BAD_REQUEST);
    }
    assert_eq!(get().await["revision"], 2);
    put("staff", 2, json!([operator]))
        .await
        .assert_status(StatusCode::NO_CONTENT);
    // A draft from before the removal is a conflict; adding it back is refused.
    put("staff", 2, json!([stored, operator]))
        .await
        .assert_status(StatusCode::CONFLICT);
    put("staff", 3, json!([stored, operator]))
        .await
        .assert_status(StatusCode::BAD_REQUEST);

    let events = env.db.collection::<Document>("audit_events");
    let rejected = doc! {"action":"users.assign_roles", "outcome":"rejected"};
    assert_eq!(events.count_documents(rejected).await.unwrap(), 5);
}

#[tokio::test]
async fn the_repository_and_level_deletion_leave_inactive_grants_as_stored() {
    use lekton::auth::authorization::{Grant, Role, Scope};
    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    env.create_test_user("staff", "staff@test.com", false).await;
    env.seed_source_auditor("staff", "alpha", "2099-12-02T00:00:00Z")
        .await;
    let roles = &env.app_state.role_repo;
    let inactive = roles.for_user("staff").await.unwrap().grants.remove(0);
    let level = Grant {
        role: Role::AccessAdministrator,
        scope: Scope::AccessLevel("architect".into()),
        expires_at: None,
    };

    assert!(roles
        .replace_for_user("other", 0, vec![inactive.clone()])
        .await
        .is_err());
    let grants = vec![inactive.clone(), level];
    assert!(!roles
        .replace_for_user("staff", 0, grants.clone())
        .await
        .unwrap());
    assert!(roles.replace_for_user("staff", 1, grants).await.unwrap());

    env.server_permissive()
        .delete("/api/v1/admin/access-levels/architect")
        .add_cookie(env.auth_cookie(&admin))
        .await
        .assert_status(StatusCode::NO_CONTENT);
    let left = roles.for_user("staff").await.unwrap();
    assert_eq!((left.revision, left.grants), (3, vec![inactive]));
}
