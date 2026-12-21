use crate::common;

use serde_json::json;

// ── Access Level Management ─────────────────────────────────────────────────

#[tokio::test]
async fn access_level_list_returns_seeded_defaults() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    // Seed default levels
    env.access_level_repo.seed_defaults().await.unwrap();

    // Create admin user and get auth cookie
    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;

    let response = server
        .get("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .await;

    response.assert_status_ok();
    let body: Vec<serde_json::Value> = response.json();
    assert!(body.len() >= 4, "should have at least 4 default levels");

    let names: Vec<&str> = body.iter().filter_map(|l| l["name"].as_str()).collect();
    assert!(names.contains(&"public"));
    assert!(names.contains(&"internal"));
    assert!(names.contains(&"developer"));
    assert!(names.contains(&"architect"));
}

#[tokio::test]
async fn access_level_create_success() {
    let env = common::TestEnv::start().await;
    let server = env.server();
    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;

    let response = server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "custom-level",
            "label": "Custom Level",
            "description": "A custom access level for testing",
            "sort_order": 50
        }))
        .await;

    response.assert_status(axum::http::StatusCode::CREATED);
    let body: serde_json::Value = response.json();
    assert_eq!(body["name"].as_str(), Some("custom-level"));
    assert_eq!(body["label"].as_str(), Some("Custom Level"));
    assert!(!body["is_system"].as_bool().unwrap_or(true));
}

#[tokio::test]
async fn access_level_create_duplicate_fails() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();
    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;

    let payload = json!({
        "name": "duplicate-level",
        "label": "Duplicate",
        "description": "First creation",
        "sort_order": 10
    });

    server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&payload)
        .expect_success()
        .await;

    let response = server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&payload)
        .await;

    response.assert_status(axum::http::StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn access_level_create_empty_name_fails() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();
    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;

    let response = server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "   ",
            "label": "Empty",
            "description": "Should fail",
            "sort_order": 10
        }))
        .await;

    response.assert_status(axum::http::StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn access_level_update_success() {
    let env = common::TestEnv::start().await;
    let server = env.server();
    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;

    // Create first
    server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "updatable",
            "label": "Original",
            "description": "Original description",
            "sort_order": 10
        }))
        .await;

    // Update
    let response = server
        .put("/api/v1/admin/access-levels/updatable")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "label": "Updated Label",
            "description": "Updated description",
            "sort_order": 20
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["label"].as_str(), Some("Updated Label"));
}

#[tokio::test]
async fn access_level_update_not_found() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();
    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;

    let response = server
        .put("/api/v1/admin/access-levels/nonexistent")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "label": "Does not matter",
            "description": "N/A",
            "sort_order": 10
        }))
        .await;

    response.assert_status(axum::http::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn access_level_delete_success() {
    let env = common::TestEnv::start().await;
    let server = env.server();
    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;

    // Create a custom level
    server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "deletable",
            "label": "Deletable",
            "description": "Will be deleted",
            "sort_order": 99
        }))
        .await;

    // Delete it
    let response = server
        .delete("/api/v1/admin/access-levels/deletable")
        .add_cookie(env.auth_cookie(&admin))
        .await;

    response.assert_status(axum::http::StatusCode::NO_CONTENT);

    // Verify it's gone
    let found = env
        .access_level_repo
        .find_by_name("deletable")
        .await
        .unwrap();
    assert!(found.is_none());
}

#[tokio::test]
async fn access_level_delete_system_level_fails() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();
    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;

    // Seed defaults so "public" (is_system=true) exists
    env.access_level_repo.seed_defaults().await.unwrap();

    let response = server
        .delete("/api/v1/admin/access-levels/public")
        .add_cookie(env.auth_cookie(&admin))
        .await;

    response.assert_status(axum::http::StatusCode::FORBIDDEN);
}

// ── User Management ─────────────────────────────────────────────────────────

#[tokio::test]
async fn admin_list_users() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;
    env.create_test_user("user-1", "user1@test.com", false)
        .await;
    env.create_test_user("user-2", "user2@test.com", false)
        .await;

    let response = server
        .get("/api/v1/admin/users")
        .add_cookie(env.auth_cookie(&admin))
        .await;

    response.assert_status_ok();
    let users: Vec<serde_json::Value> = response.json();
    assert_eq!(users.len(), 3);
}

#[tokio::test]
async fn admin_get_user() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;
    env.create_test_user("user-1", "user1@test.com", false)
        .await;

    let response = server
        .get("/api/v1/admin/users/user-1")
        .add_cookie(env.auth_cookie(&admin))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["id"].as_str(), Some("user-1"));
    assert_eq!(body["email"].as_str(), Some("user1@test.com"));
}

#[tokio::test]
async fn admin_set_user_access_levels() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;
    env.create_test_user("user-1", "user1@test.com", false)
        .await;

    env.access_level_repo.seed_defaults().await.unwrap();

    let response = server
        .put("/api/v1/admin/users/user-1/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "assigned_access_levels": ["internal"],
            "can_write": true,
            "can_read_draft": false,
            "can_write_draft": false
        }))
        .await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["id"].as_str(), Some("user-1"));
    assert!(body["assigned_access_levels"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l.as_str() == Some("internal")));
}

// ── Auth Guards ──────────────────────────────────────────────────────────────

#[tokio::test]
async fn admin_endpoints_reject_unauthenticated() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();

    // All admin endpoints should return 401 without auth cookie
    server
        .get("/api/v1/admin/access-levels")
        .await
        .assert_status(axum::http::StatusCode::UNAUTHORIZED);

    server
        .post("/api/v1/admin/access-levels")
        .json(&json!({"name": "x", "label": "X", "description": "", "sort_order": 0}))
        .await
        .assert_status(axum::http::StatusCode::UNAUTHORIZED);

    server
        .get("/api/v1/admin/users")
        .await
        .assert_status(axum::http::StatusCode::UNAUTHORIZED);

    server
        .get("/api/v1/admin/users/any-id")
        .await
        .assert_status(axum::http::StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn admin_endpoints_reject_non_admin() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();

    let regular = env.create_test_user("user-1", "user@test.com", false).await;

    server
        .get("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&regular))
        .await
        .assert_status(axum::http::StatusCode::FORBIDDEN);

    server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&regular))
        .json(&json!({"name": "x", "label": "X", "description": "", "sort_order": 0}))
        .await
        .assert_status(axum::http::StatusCode::FORBIDDEN);

    server
        .get("/api/v1/admin/users")
        .add_cookie(env.auth_cookie(&regular))
        .await
        .assert_status(axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn admin_set_access_levels_nonexistent_user() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();

    let admin = env
        .create_test_user("admin-1", "admin@test.com", true)
        .await;

    let response = server
        .put("/api/v1/admin/users/nonexistent-user/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "assigned_access_levels": [],
            "can_write": false,
            "can_read_draft": false,
            "can_write_draft": false
        }))
        .await;

    response.assert_status(axum::http::StatusCode::NOT_FOUND);
}

// ── Service Token Management ─────────────────────────────────────────────────

#[tokio::test]
async fn admin_create_service_token_returns_raw_token() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let admin = env
        .create_test_user("st-admin-1", "st-admin@test.com", true)
        .await;

    let response = server
        .post("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "ci-pipeline-token",
            "allowed_scopes": ["docs/*"],
            "can_write": true
        }))
        .await;

    let body: serde_json::Value = response.json();
    assert!(body["raw_token"].is_string());
    assert!(!body["raw_token"].as_str().unwrap().is_empty());
    assert_eq!(body["name"], "ci-pipeline-token");
    assert_eq!(body["allowed_scopes"], json!(["docs/*"]));
}

#[tokio::test]
async fn admin_list_service_tokens_hides_hash() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let admin = env
        .create_test_user("st-admin-2", "st-admin2@test.com", true)
        .await;

    // Create a token first
    server
        .post("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "list-test-token",
            "allowed_scopes": ["list-test/*"],
            "can_write": true
        }))
        .await;

    // List tokens
    let response = server
        .get("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&admin))
        .await;

    let body: serde_json::Value = response.json();
    let tokens = body.as_array().unwrap();
    assert!(!tokens.is_empty());

    // No token_hash or raw_token should be present
    let token = &tokens[0];
    assert!(token.get("token_hash").is_none());
    assert!(token.get("raw_token").is_none());
    assert!(token["name"].is_string());
    assert!(token["is_active"].is_boolean());
}

#[tokio::test]
async fn admin_deactivate_service_token() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let admin = env
        .create_test_user("st-admin-3", "st-admin3@test.com", true)
        .await;

    // Create
    let create_resp = server
        .post("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "deact-test-token",
            "allowed_scopes": ["deact/*"],
            "can_write": true
        }))
        .await;

    let create_body: serde_json::Value = create_resp.json();
    let id = create_body["id"].as_str().unwrap();

    // Deactivate
    server
        .delete(&format!("/api/v1/admin/service-tokens/{id}"))
        .add_cookie(env.auth_cookie(&admin))
        .await;

    // Verify via list
    let list_resp = server
        .get("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&admin))
        .await;

    let tokens: Vec<serde_json::Value> = list_resp.json();
    let deactivated = tokens.iter().find(|t| t["name"] == "deact-test-token");
    assert!(deactivated.is_some());
    assert_eq!(deactivated.unwrap()["is_active"], false);
}

#[tokio::test]
async fn admin_create_token_rejects_overlapping_scopes() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();

    let admin = env
        .create_test_user("st-admin-4", "st-admin4@test.com", true)
        .await;

    // Create first token
    server
        .post("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "first-overlap",
            "allowed_scopes": ["overlap/*"],
            "can_write": true
        }))
        .await;

    // Try to create second with overlapping scope
    let response = server
        .post("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({
            "name": "second-overlap",
            "allowed_scopes": ["overlap/sub/*"],
            "can_write": true
        }))
        .await;

    response.assert_status_bad_request();
}

#[tokio::test]
async fn admin_non_admin_cannot_manage_tokens() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();

    let user = env
        .create_test_user("st-nonadmin", "nonadmin@test.com", false)
        .await;

    let response = server
        .get("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&user))
        .await;

    response.assert_status_forbidden();
}

#[tokio::test]
async fn catalog_audit_correlates_changes_without_copying_free_text() {
    use mongodb::bson::{doc, Document};
    let env = common::TestEnv::start().await;
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let user = env.create_test_user("user", "user@test.com", false).await;
    let server = env.server_permissive();
    let path = "/api/v1/admin/access-levels";
    let body = json!({"name":"  Team ", "label":"Private label", "description":"Private details"});
    server
        .post(path)
        .add_cookie(env.auth_cookie(&user))
        .json(&body)
        .await
        .assert_status(axum::http::StatusCode::FORBIDDEN);
    server
        .post(path)
        .add_cookie(env.auth_cookie(&admin))
        .json(&body)
        .await
        .assert_status(axum::http::StatusCode::CREATED);
    server
        .put(&format!("{path}/team"))
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"label":"New","description":"Private details"}))
        .await
        .assert_status_ok();
    server
        .delete(&format!("{path}/team"))
        .add_cookie(env.auth_cookie(&admin))
        .await
        .assert_status(axum::http::StatusCode::NO_CONTENT);
    let events = env.db.collection::<Document>("audit_events");
    assert_eq!(
        events
            .count_documents(
                doc! {"actor_id":"user", "outcome":"denied", "change":{"$exists":false}}
            )
            .await
            .unwrap(),
        1
    );
    for operation in ["create", "update", "delete"] {
        let event = events.find_one(doc! {"actor_id":"admin", "action":"access_levels.manage", "channel":"rest", "target_level":"team", "operation":operation,"outcome":"requested"}).await.unwrap().unwrap();
        assert!(!event.to_string().contains("Private"));
        if operation == "update" {
            let change = event.get_document("change").unwrap();
            assert!(change.get_bool("label_changed").unwrap());
            assert!(!change.get_bool("description_changed").unwrap());
        }
        assert_eq!(
            events
                .count_documents(
                    doc! {"request_id":event.get_str("request_id").unwrap(),"outcome":"applied"}
                )
                .await
                .unwrap(),
            1
        );
    }
    assert!(env
        .app_state
        .audit_repo
        .role_history(None, None, None, None)
        .await
        .unwrap()
        .events
        .is_empty());
}

#[tokio::test]
async fn scoped_access_changes_check_both_sides_of_the_delta_and_all_parents() {
    use axum::http::StatusCode;
    use lekton::auth::authorization::{Grant, Role, Scope};
    use mongodb::bson::{doc, Document};
    use serde_json::Value;

    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let actor = env
        .create_test_user("delegate", "ops@test.com", false)
        .await;
    env.create_test_user("staff", "staff@test.com", false).await;
    let server = env.server_permissive();
    let grant = |name: &str| Grant {
        role: Role::AccessAdministrator,
        scope: Scope::AccessLevel(name.into()),
        expires_at: None,
    };
    let roles = &env.app_state.role_repo;
    let target = "/api/v1/admin/users/staff/access-levels";
    let put = |id: &str, levels: Value| {
        server
            .put(&format!("/api/v1/admin/users/{id}/access-levels"))
            .add_cookie(env.auth_cookie(&actor))
            .json(&json!({"assigned_access_levels":levels}))
    };
    server
        .put(target)
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"assigned_access_levels":["architect"], "can_write":true}))
        .await
        .assert_status_ok();
    let stale = env
        .app_state
        .user_repo
        .find_user_by_id("staff")
        .await
        .unwrap()
        .unwrap();
    put("staff", json!([]))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    assert!(roles
        .replace_for_user("delegate", 0, vec![grant("developer")])
        .await
        .unwrap());
    put("staff", json!(["architect", "developer"]))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    assert!(roles
        .replace_for_user("delegate", 1, vec![grant("developer"), grant("internal")])
        .await
        .unwrap());
    for id in ["delegate", "admin"] {
        put(id, json!(["internal"]))
            .await
            .assert_status(StatusCode::FORBIDDEN);
    }
    for levels in [
        json!([]),
        json!(["developer"]),
        json!(["architect", "public"]),
    ] {
        put("staff", levels)
            .await
            .assert_status(StatusCode::FORBIDDEN);
    }
    server
        .put(target)
        .add_cookie(env.auth_cookie(&actor))
        .json(&json!({"assigned_access_levels":["architect"], "can_write":false}))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    let response = put("staff", json!(["architect", "developer"])).await;
    response.assert_status_ok();
    let body: Value = response.json();
    assert_eq!(body["can_write"], true);
    assert!(body.get("provider_sub").is_none());
    assert!(matches!(
        env.app_state
            .user_repo
            .set_user_access_levels(&stale, &(&stale).into(), vec![])
            .await,
        Err(lekton::error::AppError::Conflict(_))
    ));
    put("staff", json!(["architect"])).await.assert_status_ok();
    let events = env.db.collection::<Document>("audit_events");
    assert_eq!(events.count_documents(doc! {"actor_id":"delegate","action":"users.manage_access",
        "target_user_id":"staff","outcome":"requested","change.before.assigned_access_levels":["architect"],
        "change.after.assigned_access_levels":["architect","developer"]}).await.unwrap(),1);
    assert_eq!(
        events
            .count_documents(doc! {"outcome":"denied","change":{"$exists":true}})
            .await
            .unwrap(),
        0
    );
    let users = server
        .get("/api/v1/admin/users")
        .add_cookie(env.auth_cookie(&actor))
        .await;
    assert!(!users.text().contains("admin@test.com"));
    assert!(!users.text().contains("provider_sub"));
    assert!(roles.replace_for_user("delegate", 2, vec![]).await.unwrap());
    put("staff", json!(["architect", "developer"]))
        .await
        .assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn inheritance_is_delegated_from_the_parent_and_cannot_expand_the_actor() {
    use axum::http::StatusCode;
    use lekton::auth::authorization::{Grant, Role, Scope};
    use serde_json::Value;

    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let actor = env
        .create_test_user("delegate", "ops@test.com", false)
        .await;
    let server = env.server_permissive();
    for (name, parents) in [
        ("microservices-docs", vec![]),
        ("infra-docs", vec![]),
        ("cloud-developer", vec!["internal"]),
        ("team", vec!["cloud-developer"]),
    ] {
        server
            .post("/api/v1/admin/access-levels")
            .add_cookie(env.auth_cookie(&admin))
            .json(&json!({"name":name,"label":name,"description":"","inherits_from":parents}))
            .await
            .assert_status(StatusCode::CREATED);
    }
    let grant = |name: &str| Grant {
        role: Role::AccessAdministrator,
        scope: Scope::AccessLevel(name.into()),
        expires_at: None,
    };
    let roles = &env.app_state.role_repo;
    assert!(roles
        .replace_for_user(
            "delegate",
            0,
            vec![
                grant("microservices-docs"),
                grant("infra-docs"),
                grant("developer")
            ]
        )
        .await
        .unwrap());
    let put = |name: &str, label: &str, parents: Value| {
        server
            .put(&format!("/api/v1/admin/access-levels/{name}"))
            .add_cookie(env.auth_cookie(&actor))
            .json(&json!({"label":label,"description":"","inherits_from":parents}))
    };
    let cloud = "cloud-developer";
    let stale = env
        .access_level_repo
        .find_by_name(cloud)
        .await
        .unwrap()
        .unwrap();
    put(
        cloud,
        cloud,
        json!(["internal", "microservices-docs", "infra-docs"]),
    )
    .await
    .assert_status_ok();
    assert!(matches!(
        env.access_level_repo.update(&stale, stale.clone()).await,
        Err(lekton::error::AppError::Conflict(_))
    ));
    // Cannot drop an unrelated parent or grant developer, which includes internal.
    for parents in [json!([]), json!(["internal", "developer"])] {
        put(cloud, cloud, parents)
            .await
            .assert_status(StatusCode::FORBIDDEN);
    }
    put(cloud, "renamed", json!(["internal"]))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    put("public", "Public", json!(["infra-docs"]))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    put(cloud, cloud, json!(["internal"]))
        .await
        .assert_status_ok();
    server
        .put("/api/v1/admin/users/delegate/access-levels")
        .add_cookie(env.auth_cookie(&admin))
        .json(&json!({"assigned_access_levels":["team"]}))
        .await
        .assert_status_ok();
    // The session predates the assignment and team inherits cloud-developer.
    put(cloud, cloud, json!(["internal", "infra-docs"]))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    server
        .delete("/api/v1/admin/access-levels/cloud-developer")
        .add_cookie(env.auth_cookie(&actor))
        .await
        .assert_status(StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn delegate_cannot_lock_out_another_access_administrator_via_inheritance() {
    use axum::http::StatusCode;
    use lekton::auth::authorization::{Grant, Role, Scope};

    let env = common::TestEnv::start().await;
    env.access_level_repo.seed_defaults().await.unwrap();
    let admin = env.create_test_user("admin", "admin@test.com", true).await;
    let alice = env.create_test_user("alice", "alice@test.com", false).await;
    let mallory = env
        .create_test_user("mallory", "mallory@test.com", false)
        .await;
    let server = env.server_permissive();

    for (name, parents) in [
        ("team-a", vec![]),
        ("team-b", vec![]),
        ("sub-team", vec!["team-b"]),
    ] {
        server
            .post("/api/v1/admin/access-levels")
            .add_cookie(env.auth_cookie(&admin))
            .json(&json!({"name":name,"label":name,"description":"","inherits_from":parents}))
            .await
            .assert_status(StatusCode::CREATED);
    }

    let grant = |name: &str| Grant {
        role: Role::AccessAdministrator,
        scope: Scope::AccessLevel(name.into()),
        expires_at: None,
    };
    let roles = &env.app_state.role_repo;
    assert!(roles
        .replace_for_user("alice", 0, vec![grant("team-b"), grant("sub-team")])
        .await
        .unwrap());
    assert!(roles
        .replace_for_user("mallory", 0, vec![grant("team-a")])
        .await
        .unwrap());

    // Mallory creates a fresh empty level she controls, then tries to inject it
    // into Alice's level (`team-b`) and into `sub-team` — both must be denied.
    server
        .post("/api/v1/admin/access-levels")
        .add_cookie(env.auth_cookie(&mallory))
        .json(&json!({"name":"poison","label":"poison","description":"","inherits_from":[]}))
        .await
        .assert_status(StatusCode::CREATED);

    for (target, parents) in [
        ("team-b", json!(["poison"])),
        ("sub-team", json!(["team-b", "poison"])),
    ] {
        server
            .put(&format!("/api/v1/admin/access-levels/{target}"))
            .add_cookie(env.auth_cookie(&mallory))
            .json(&json!({"label":target,"description":"","inherits_from":parents}))
            .await
            .assert_status(StatusCode::FORBIDDEN);
    }

    // Alice remains able to assign `team-b` to another user.
    let staff = env.create_test_user("staff", "staff@test.com", false).await;
    server
        .put(&format!(
            "/api/v1/admin/users/{}/access-levels",
            staff.user_id
        ))
        .add_cookie(env.auth_cookie(&alice))
        .json(&json!({"assigned_access_levels": ["team-b"]}))
        .await
        .assert_status_ok();
}
