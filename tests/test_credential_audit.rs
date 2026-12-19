mod common;

use axum::http::StatusCode;
use futures::TryStreamExt;
use lekton::db::audit_repository::{AuditDetails, AuditFilter, AuditKind, AuditRecord, Outcome};
use mongodb::bson::Document;
use serde_json::{json, Value};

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
