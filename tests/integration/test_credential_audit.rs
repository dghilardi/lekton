use crate::common;

use axum::{
    body::Body,
    extract::State,
    http::{Request, StatusCode},
    response::IntoResponse,
    routing::post,
    Router,
};
use futures::TryStreamExt;
use lekton::app::AppState;
use lekton::db::audit_repository::{
    AuditDetails, AuditFilter, AuditKind, AuditRecord, CredentialKind, CredentialOperation, Outcome,
};
use leptos::{prelude::provide_context, server_fn::ServerFn};
use mongodb::bson::Document;
use serde_json::{json, Value};

async fn server_fn(State(state): State<AppState>, request: Request<Body>) -> impl IntoResponse {
    leptos_axum::handle_server_fns_with_context(move || provide_context(state.clone()), request)
        .await
}

async fn credential_events(env: &common::TestEnv, owner: Option<&str>) -> Vec<AuditRecord> {
    let mut events = env
        .app_state
        .audit_repo
        .history(
            AuditFilter {
                kind: Some(AuditKind::Credential),
                target_user_id: owner.map(Into::into),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap()
        .events;
    events.reverse();
    events
}

fn summary(events: &[AuditRecord]) -> Vec<(String, String, Outcome)> {
    events
        .iter()
        .map(|e| match &e.details {
            AuditDetails::Credential { operation, .. } => (
                e.actor_id.clone(),
                serde_json::to_value(operation)
                    .unwrap()
                    .as_str()
                    .unwrap()
                    .to_owned(),
                e.outcome,
            ),
            other => panic!("unexpected {other:?}"),
        })
        .collect()
}

#[tokio::test]
async fn rest_credential_writes_and_refusals_are_audited_without_secrets() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();
    let alice = env.create_test_user("alice", "alice@test.com", false).await;
    let bob = env.create_test_user("bob", "bob@test.com", false).await;
    let root = env.create_test_user("root", "root@test.com", true).await;

    let created: Value = server
        .post("/api/v1/user/pats")
        .add_cookie(env.auth_cookie(&alice))
        .json(&json!({"name": "alice laptop"}))
        .await
        .json();
    let (pat, raw) = (
        created["id"].as_str().unwrap(),
        created["raw_token"].as_str().unwrap(),
    );

    let toggle = |user, id: &str, active| {
        server
            .patch(&format!("/api/v1/user/pats/{id}"))
            .add_cookie(env.auth_cookie(user))
            .json(&json!({"active": active}))
    };
    toggle(&bob, pat, false)
        .await
        .assert_status(StatusCode::FORBIDDEN);
    toggle(&alice, pat, false)
        .await
        .assert_status(StatusCode::NO_CONTENT);
    server
        .patch(&format!("/api/v1/admin/pats/{pat}"))
        .add_cookie(env.auth_cookie(&bob))
        .json(&json!({"active": true}))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    server
        .patch(&format!("/api/v1/admin/pats/{pat}"))
        .add_cookie(env.auth_cookie(&root))
        .json(&json!({"active": true}))
        .await
        .assert_status(StatusCode::NO_CONTENT);
    server
        .delete(&format!("/api/v1/user/pats/{pat}"))
        .add_cookie(env.auth_cookie(&bob))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    server
        .delete(&format!("/api/v1/user/pats/{pat}"))
        .add_cookie(env.auth_cookie(&alice))
        .await
        .assert_status(StatusCode::NO_CONTENT);

    let alice_pat = credential_events(&env, Some("alice")).await;
    let expected = [
        ("alice", "create", Outcome::Requested),
        ("alice", "create", Outcome::Applied),
        ("bob", "deactivate", Outcome::Denied),
        ("alice", "deactivate", Outcome::Requested),
        ("alice", "deactivate", Outcome::Applied),
        ("root", "activate", Outcome::Requested),
        ("root", "activate", Outcome::Applied),
        ("bob", "delete", Outcome::Denied),
        ("alice", "delete", Outcome::Requested),
        ("alice", "delete", Outcome::Applied),
    ]
    .map(|(a, o, r)| (a.to_owned(), o.to_owned(), r));
    assert_eq!(summary(&alice_pat), expected);
    assert!(alice_pat.iter().all(|e| e.channel == "rest"));

    // A non-admin service token request is refused before validation.
    server
        .post("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&bob))
        .json(&json!({"name": "x", "allowed_scopes": [], "can_write": true}))
        .await
        .assert_status(StatusCode::FORBIDDEN);
    let svc: Value = server
        .post("/api/v1/admin/service-tokens")
        .add_cookie(env.auth_cookie(&root))
        .json(&json!({"name": "ci deploy", "allowed_scopes": ["ci/*"], "can_write": true}))
        .await
        .json();
    let svc_id = svc["id"].as_str().unwrap();
    let svc_raw = svc["raw_token"].as_str().unwrap();
    server
        .delete(&format!("/api/v1/admin/service-tokens/{svc_id}"))
        .add_cookie(env.auth_cookie(&root))
        .await
        .assert_status(StatusCode::NO_CONTENT);

    // Without an owner filter the timeline also has the refusals that ended
    // before the token was read: non-admin calls to admin operations.
    let all = credential_events(&env, None).await;
    assert_eq!(summary(&all[..5]), expected[..5]);
    assert_eq!(
        summary(&all[5..6]),
        [("bob".to_owned(), "activate".to_owned(), Outcome::Denied)]
    );
    assert!(matches!(
        &all[5].details,
        AuditDetails::Credential { credential_id: Some(id), target_user_id: None, .. } if id == pat
    ));
    assert_eq!(summary(&all[6..11]), expected[5..]);
    let rest = &all[11..];
    let expected = [
        ("bob", "create", Outcome::Denied),
        ("root", "create", Outcome::Requested),
        ("root", "create", Outcome::Applied),
        ("root", "deactivate", Outcome::Requested),
        ("root", "deactivate", Outcome::Applied),
    ]
    .map(|(a, o, r)| (a.to_owned(), o.to_owned(), r));
    assert_eq!(summary(rest), expected);
    assert!(matches!(
        &rest[0].details,
        AuditDetails::Credential {
            credential_id: None,
            ..
        }
    ));

    // Raw documents never contain the token, its hash, its name or scopes.
    let raw_rows: Vec<Document> = env
        .db
        .collection::<Document>("audit_events")
        .find(mongodb::bson::doc! {"action": "credentials.manage"})
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(raw_rows.len(), all.len());
    let dump = format!("{raw_rows:?}");
    let hash = lekton::auth::token_service::TokenService::hash_token(raw);
    for secret in [
        raw,
        svc_raw,
        hash.as_str(),
        "alice laptop",
        "ci deploy",
        "ci/*",
    ] {
        assert!(!dump.contains(secret), "{secret} leaked into audit");
    }
}

#[tokio::test]
async fn web_service_tokens_are_audited_return_stored_id_and_reject_demoted_admins() {
    use lekton::server::service_tokens::{
        CreateServiceToken, CreateTokenResult, DeactivateServiceToken,
    };

    let env = common::TestEnv::start().await;
    let alice = env.create_test_user("alice", "alice@test.com", false).await;
    let root = env.create_test_user("root", "root@test.com", true).await;
    let root_cookie = env.auth_cookie(&root);

    let server = axum_test::TestServer::new(
        Router::new()
            .route(CreateServiceToken::PATH, post(server_fn))
            .route(DeactivateServiceToken::PATH, post(server_fn))
            .with_state(env.app_state.clone()),
    );

    // Non-admin refusal is audited before validation.
    let denied = server
        .post(CreateServiceToken::PATH)
        .add_cookie(env.auth_cookie(&alice))
        .form(&CreateServiceToken {
            name: "".into(),
            scopes: "".into(),
            can_write: false,
        })
        .await;
    assert!(!denied.status_code().is_success());

    // Admin creates a service token; returned ID matches DB record.
    let resp = server
        .post(CreateServiceToken::PATH)
        .add_cookie(root_cookie.clone())
        .form(&CreateServiceToken {
            name: "web-ci".into(),
            scopes: "docs/*".into(),
            can_write: true,
        })
        .await;
    resp.assert_status_ok();
    let created: CreateTokenResult = resp.json();
    let stored = env
        .app_state
        .service_token_repo
        .find_by_id(&created.id)
        .await
        .unwrap()
        .expect("returned id must match the stored service token");
    assert_eq!(stored.name, "web-ci");

    // Admin deactivates it through the web server function.
    server
        .post(DeactivateServiceToken::PATH)
        .add_cookie(root_cookie.clone())
        .form(&DeactivateServiceToken {
            id: created.id.clone(),
        })
        .await
        .assert_status_ok();
    assert!(
        !env.app_state
            .service_token_repo
            .find_by_id(&created.id)
            .await
            .unwrap()
            .unwrap()
            .is_active
    );

    // Demoting root in MongoDB blocks their stale admin JWT immediately.
    env.db
        .collection::<Document>("users")
        .update_one(
            mongodb::bson::doc! {"id": "root"},
            mongodb::bson::doc! {"$set": {"is_admin": false}},
        )
        .await
        .unwrap();
    let demoted = server
        .post(CreateServiceToken::PATH)
        .add_cookie(root_cookie)
        .form(&CreateServiceToken {
            name: "after-demotion".into(),
            scopes: "other/*".into(),
            can_write: true,
        })
        .await;
    assert!(!demoted.status_code().is_success());

    let events = credential_events(&env, None).await;
    let expected = [
        ("alice", "create", Outcome::Denied),
        ("root", "create", Outcome::Requested),
        ("root", "create", Outcome::Applied),
        ("root", "deactivate", Outcome::Requested),
        ("root", "deactivate", Outcome::Applied),
        ("root", "create", Outcome::Denied),
    ]
    .map(|(a, o, r)| (a.to_owned(), o.to_owned(), r));
    assert_eq!(summary(&events), expected);
    assert!(events.iter().all(|e| e.channel == "web"));
}

/// Regression for #208: every way to create a PAT records a request refused by
/// validation, without anything the caller sent.
#[tokio::test]
async fn pat_requests_refused_by_validation_are_audited_without_caller_text() {
    use lekton::auth::token_service::TokenService;
    use lekton::server::pats::{CreateMachinePat, CreateUserPat};

    const REST: &str = "/api/v1/user/pats";
    let env = common::TestEnv::start().await;
    let alice = env.create_test_user("alice", "alice@test.com", false).await;
    let root = env.create_test_user("root", "root@test.com", true).await;
    let mut state = env.app_state.clone();
    state.allow_unlimited_pats = false;
    let server = axum_test::TestServer::new(
        Router::new()
            .route(REST, post(lekton::api::pat::create_user_pat_handler))
            .route(CreateUserPat::PATH, post(server_fn))
            .route(CreateMachinePat::PATH, post(server_fn))
            .with_state(state),
    );

    let on_source = |role: &str, expires_at: Option<&str>| {
        let scope = json!({"type": "source", "id": "caller-source"});
        json!({"role": role, "scope": scope, "expires_at": expires_at})
    };
    let current = on_source("feedback_manager", None);
    let refused = [
        json!({"name": "  ", "limits": {}}),
        json!({"name": "caller-name", "limits": null}),
        json!({"name": "caller-name", "limits": {
            "grants": [on_source("platform_operator", None)],
        }}),
        json!({"name": "caller-name", "limits": {
            "grants": [on_source("feedback_manager", Some("2020-01-01T00:00:00Z"))],
        }}),
        json!({"name": "caller-name", "limits": {
            "grants": [current, current],
            "access_levels": ["caller-level"],
        }}),
    ];

    for (path, user, kind, owner, channel) in [
        (REST, &alice, CredentialKind::Pat, Some("alice"), "rest"),
        (
            CreateUserPat::PATH,
            &alice,
            CredentialKind::Pat,
            Some("alice"),
            "web",
        ),
        (
            CreateMachinePat::PATH,
            &root,
            CredentialKind::Machine,
            None,
            "web",
        ),
    ] {
        let create = |body: &Value| {
            server
                .post(path)
                .add_cookie(env.auth_cookie(user))
                .json(body)
        };
        let before = credential_events(&env, None).await.len();
        for body in &refused {
            assert!(!create(body).await.status_code().is_success(), "{body}");
        }
        let events = credential_events(&env, None).await;
        assert_eq!(events.len(), before + refused.len(), "{path}");
        for event in &events[before..] {
            assert_eq!(event.actor_id, user.user_id);
            assert_eq!(event.channel, channel);
            assert_eq!(event.outcome, Outcome::Rejected);
            assert!(
                matches!(&event.details, AuditDetails::Credential {
                    operation: CredentialOperation::Create,
                    credential_id: None,
                    credential_kind: Some(recorded),
                    target_user_id,
                    ..
                } if *recorded == kind && target_user_id.as_deref() == owner),
                "{event:?}"
            );
        }

        // A valid request still returns the token it stored.
        let created = create(&json!({"name": path, "limits": {}})).await;
        assert!(created.status_code().is_success(), "{}", created.text());
        let created: Value = created.json();
        let stored = env
            .service_token_repo
            .find_by_id(created["id"].as_str().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (stored.name.as_str(), stored.user_id.as_deref()),
            (path, owner)
        );
        let raw_token = created["raw_token"].as_str().unwrap();
        assert_eq!(stored.token_hash, TokenService::hash_token(raw_token));
    }

    let rows: Vec<Document> = env
        .db
        .collection::<Document>("audit_events")
        .find(mongodb::bson::doc! {"outcome": "rejected"})
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(rows.len(), 3 * refused.len());
    let dump = format!("{rows:?}");
    for text in [
        "caller-",
        "feedback_manager",
        "platform_operator",
        "2020-01",
    ] {
        assert!(!dump.contains(text), "{text} leaked into audit");
    }
}
