use crate::common::TestEnv;
use axum::{routing::post, Router};
use lekton::api::{prompts, releases, schemas};
use lekton::auth::token_service::TokenService;
use lekton::db::audit_repository::{
    AuditDetails, AuditFilter, AuditKind, AuditRecord, Outcome, PublicationOperation,
};
use mongodb::bson::{doc, Document};
use serde_json::{json, Value};

const FINALIZE: &str = "/api/v1/releases/finalize";
const PROMOTE: &str = "/api/v1/releases/promote";
const SCHEMA: &str = "/api/v1/schemas";
const PROMPT: &str = "/api/v1/prompts/ingest";
const SCHEMA_SYNC: &str = "/api/v1/schemas/sync";
const PROMPT_SYNC: &str = "/api/v1/prompts/sync";

async fn setup() -> (TestEnv, axum_test::TestServer) {
    let env = TestEnv::start().await;
    let mut state = env.app_state.clone();
    state.features.doc_versioning = true;
    let app = axum_test::TestServer::new(
        Router::new()
            .route(FINALIZE, post(releases::finalize_release_handler))
            .route(PROMOTE, post(releases::promote_release_handler))
            .route(SCHEMA, post(schemas::ingest_schema_handler))
            .route(PROMPT, post(prompts::prompt_ingest_handler))
            .route(SCHEMA_SYNC, post(schemas::schema_sync_handler))
            .route(PROMPT_SYNC, post(prompts::prompt_sync_handler))
            .with_state(state),
    );
    // Different sources make the first release's implicit promotion independent
    // of the explicit one, including when a write is blocked.
    env.release_repo.stage("billing", "1.0", &[]).await.unwrap();
    env.release_repo.register("orders", "1.0").await.unwrap();
    (env, app)
}

fn requests(token: &str) -> [(&'static str, Value, PublicationOperation); 4] {
    use PublicationOperation::*;
    [
        (
            FINALIZE,
            json!({"service_token":token, "source_id":"billing","release":"1.0"}),
            FinalizeRelease,
        ),
        (
            PROMOTE,
            json!({"service_token":token, "source_id":"orders","release":"1.0"}),
            PromoteRelease,
        ),
        (
            SCHEMA,
            json!({
                "service_token":token, "name":"ops/api", "version":"2.0", "schema_type":"openapi",
                "content":"private-schema-body", "service_owner":"private-owner"
            }),
            IngestSchema {
                name: Some("ops/api".into()),
                version: Some("2.0".into()),
            },
        ),
        (
            PROMPT,
            json!({
                "service_token":token, "slug":"ops/help", "name":"private-title",
                "description":"private-description", "prompt_body":"private-prompt-body",
                "access_level":"public", "status":"active", "owner":"private-owner"
            }),
            IngestPrompt {
                slug: Some("ops/help".into()),
            },
        ),
    ]
}

async fn history(env: &TestEnv) -> Vec<AuditRecord> {
    env.app_state
        .audit_repo
        .history(
            AuditFilter {
                kind: Some(AuditKind::Publication),
                ..Default::default()
            },
            None,
        )
        .await
        .unwrap()
        .events
}

async fn check_pair(
    env: &TestEnv,
    actor: &str,
    operation: &PublicationOperation,
    outcome: Outcome,
    changed: Option<bool>,
) {
    let events = history(env).await;
    let (result, request) = (&events[0], &events[1]);
    assert_eq!(
        (request.outcome, result.outcome),
        (Outcome::Requested, outcome)
    );
    assert_eq!(request.request_id, result.request_id);
    for event in [request, result] {
        assert_eq!(event.actor_id, actor);
        assert_eq!(event.channel, "rest");
        let AuditDetails::Publication { publication } = &event.details else {
            panic!("expected publication")
        };
        assert_eq!(&publication.operation, operation);
        let source = match operation {
            PublicationOperation::FinalizeRelease => Some("billing"),
            PublicationOperation::PromoteRelease => Some("orders"),
            _ => None,
        };
        assert_eq!(publication.source_id.as_deref(), source);
        assert_eq!(publication.release.as_deref(), source.map(|_| "1.0"));
        let saved = changed.filter(|_| event.outcome == Outcome::Applied);
        assert_eq!(
            publication
                .counts
                .as_ref()
                .map(|c| (c.saved, c.unchanged, c.indexed)),
            saved.map(|v| (usize::from(v), usize::from(!v), None))
        );
    }
}

#[tokio::test]
async fn authenticated_publications_report_results_without_secrets_or_content() {
    let (env, app) = setup().await;
    let token = env
        .create_service_token("private-ci-name", vec!["ops/*".into()], true)
        .await;
    let actor = env
        .service_token_repo
        .find_by_name("private-ci-name")
        .await
        .unwrap()
        .unwrap()
        .id;
    let denied = env
        .create_service_token("private-limited", vec!["other/*".into()], true)
        .await;
    let limited_id = env
        .service_token_repo
        .find_by_name("private-limited")
        .await
        .unwrap()
        .unwrap()
        .id;
    for (path, mut body, operation) in requests(&token) {
        let artifact = matches!(path, SCHEMA | PROMPT);
        app.post(path).json(&body).await.assert_status_ok();
        check_pair(
            &env,
            &actor,
            &operation,
            Outcome::Applied,
            artifact.then_some(true),
        )
        .await;
        if artifact {
            app.post(path).json(&body).await.assert_status_ok();
            check_pair(&env, &actor, &operation, Outcome::Applied, Some(false)).await;
            body["service_token"] = json!(denied);
            app.post(path).json(&body).await.assert_status_forbidden();
            let latest = history(&env).await.remove(0);
            assert_eq!(latest.outcome, Outcome::Denied);
            assert_eq!(latest.actor_id, limited_id);
            assert!(
                matches!(latest.details, AuditDetails::Publication { publication } if publication.operation == operation)
            );
        }
        body["service_token"] = json!("test-token");
        if artifact {
            body["access_level"] = json!("private-invalid");
        } else {
            body["source_id"] = json!("missing");
        }
        app.post(path).json(&body).await.assert_status_bad_request();
        let latest = history(&env).await.remove(0);
        assert_eq!(latest.outcome, Outcome::Rejected);
        assert_eq!(latest.actor_id, "legacy");
        assert!(
            matches!(latest.details, AuditDetails::Publication { publication } if publication.operation == operation)
        );
    }
    // Read raw BSON as well. A typed projection could hide fields on disk.
    use futures::TryStreamExt;
    let raw: Vec<Document> = env
        .db
        .collection("audit_events")
        .find(doc! {})
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(raw.len(), 22);
    let encoded = serde_json::to_string(&raw).unwrap();
    for secret in [
        &token[..],
        &denied,
        "test-token",
        "private-",
        "sha256:",
        "private-prompt-body",
        "private-schema-body",
    ] {
        assert!(!encoded.contains(secret));
        assert!(!encoded.contains(&TokenService::hash_token(secret)));
    }
}

#[tokio::test]
async fn a_failed_write_leaves_an_unknown_outcome_for_each_publication() {
    let (env, app) = setup().await;
    // Fail after finalization or blob upload, when the operation may already
    // have had side effects. The alias collection also covers explicit promotion.
    for collection in ["source_release_aliases", "schemas", "prompts"] {
        env.db
            .run_command(doc! {"create":collection, "validator":{"_id":{"$exists":false}}})
            .await
            .unwrap();
    }
    for (path, body, operation) in requests("test-token") {
        app.post(path)
            .json(&body)
            .await
            .assert_status_internal_server_error();
        check_pair(&env, "legacy", &operation, Outcome::Unknown, None).await;
    }
    assert!(env
        .release_repo
        .is_release_managed("billing")
        .await
        .unwrap());
    assert_eq!(history(&env).await.len(), 8);
}

#[tokio::test]
async fn only_a_failed_intent_blocks_publications() {
    let (env, app) = setup().await;
    env.db
        .run_command(doc! {"create":"audit_events", "validator":{"outcome":{"$ne":"requested"}}})
        .await
        .unwrap();
    for (path, body, _) in requests("test-token") {
        app.post(path)
            .json(&body)
            .await
            .assert_status_internal_server_error();
    }
    assert!(!env
        .release_repo
        .is_release_managed("billing")
        .await
        .unwrap());
    assert!(env.release_repo.latest("orders").await.unwrap().is_none());
    assert!(env
        .schema_repo
        .find_by_name("ops/api")
        .await
        .unwrap()
        .is_none());
    assert!(env
        .prompt_repo
        .find_by_slug("ops/help")
        .await
        .unwrap()
        .is_none());
    for key in ["schemas/ops/api/2.0.yaml", "prompts/ops_help.yaml"] {
        assert!(env.storage.get_object(key).await.unwrap().is_none());
    }
    assert!(history(&env).await.is_empty());

    env.db
        .run_command(doc! {"collMod":"audit_events", "validator":{"outcome":"requested"}})
        .await
        .unwrap();
    for (path, body, _) in requests("test-token") {
        app.post(path).json(&body).await.assert_status_ok();
    }
    assert!(env
        .release_repo
        .is_release_managed("billing")
        .await
        .unwrap());
    assert_eq!(
        env.release_repo.latest("orders").await.unwrap().as_deref(),
        Some("1.0")
    );
    assert!(env
        .schema_repo
        .find_by_name("ops/api")
        .await
        .unwrap()
        .is_some());
    assert!(env
        .prompt_repo
        .find_by_slug("ops/help")
        .await
        .unwrap()
        .is_some());
    let events = history(&env).await;
    assert_eq!(events.len(), 4);
    assert!(events.iter().all(|e| e.outcome == Outcome::Requested));
}

#[tokio::test]
async fn releases_refused_while_imports_are_pending_are_recorded() {
    let env = TestEnv::start().await;
    // Migrations create the import sequence.
    lekton::db::migrations::build_plan()
        .run(env.db.clone())
        .await
        .unwrap();
    let mut state = env.app_state.clone();
    state.features.doc_versioning = true;
    // No worker runs, so the import stays pending.
    let queue = lekton::jobs::ingest::IngestQueue {
        repository: std::sync::Arc::new(
            lekton::db::ingest_job_repository::MongoIngestJobRepository::new(&env.db),
        ),
        config: Default::default(),
    };
    for source in ["billing", "orders"] {
        env.release_repo.register(source, "1.0").await.unwrap();
        let import = serde_json::from_value(json!({
            "service_token":"", "slug":format!("{source}/page"), "source_id":source,
            "source_path":"page.md", "title":"Page", "content":"# Page",
            "access_level":"public", "service_owner":"team"
        }))
        .unwrap();
        queue
            .enqueue(
                env.storage.as_ref(),
                import,
                "ci".into(),
                vec!["*".into()],
                None,
            )
            .await
            .unwrap();
    }
    state.ingest_queue = Some(std::sync::Arc::new(queue));
    let app = axum_test::TestServer::new(
        Router::new()
            .route(FINALIZE, post(releases::finalize_release_handler))
            .route(PROMOTE, post(releases::promote_release_handler))
            .with_state(state),
    );
    for (path, body, operation) in requests("test-token").into_iter().take(2) {
        let response = app.post(path).json(&body).await;
        response.assert_status_bad_request();
        assert!(response.text().contains("pending imports"));
        let latest = history(&env).await.remove(0);
        assert_eq!(latest.outcome, Outcome::Rejected);
        assert!(
            matches!(latest.details, AuditDetails::Publication { publication } if publication.operation == operation)
        );
    }
    // A refusal is one event: nothing was requested.
    assert_eq!(history(&env).await.len(), 2);
}

/// Publishes the schemas and prompts `ops/a` and `ops/b`. Returns the syncs that
/// name neither, with their operation and what they archive.
async fn publish_artifacts(
    app: &axum_test::TestServer,
) -> [(&'static str, Value, PublicationOperation, [&'static str; 2]); 2] {
    for name in ["ops/a", "ops/b"] {
        for (path, mut body, _) in requests("test-token").into_iter().skip(2) {
            let key = if path == SCHEMA { "name" } else { "slug" };
            body[key] = json!(name);
            app.post(path).json(&body).await.assert_status_ok();
        }
    }
    [
        (
            SCHEMA_SYNC,
            json!({"service_token":"test-token", "schemas":[], "archive_missing":true}),
            PublicationOperation::SyncSchemas,
            ["ops/a@2.0", "ops/b@2.0"],
        ),
        (
            PROMPT_SYNC,
            json!({"service_token":"test-token", "prompts":[], "archive_missing":true}),
            PublicationOperation::SyncPrompts,
            ["ops/a", "ops/b"],
        ),
    ]
}

fn archived(
    event: &AuditRecord,
    expected: &PublicationOperation,
) -> Option<(usize, usize, Vec<String>)> {
    let AuditDetails::Publication { publication } = &event.details else {
        panic!("expected publication")
    };
    assert_eq!(&publication.operation, expected);
    let counts = publication.counts.clone()?;
    Some((
        counts.archived,
        counts.archive_candidates,
        counts.archived_names,
    ))
}

#[tokio::test]
async fn archiving_schemas_and_prompts_names_what_was_archived() {
    let (env, app) = setup().await;
    let reader = env
        .create_service_token("reader", vec!["ops/*".into()], false)
        .await;
    for (path, mut body, operation, names) in publish_artifacts(&app).await {
        let before = history(&env).await.len();

        // A comparison writes nothing, so it leaves no event.
        body["archive_missing"] = json!(false);
        let plan: Value = app.post(path).json(&body).await.json();
        assert_eq!(plan["to_archive"], json!(names));
        assert_eq!(history(&env).await.len(), before);

        body["archive_missing"] = json!(true);
        body["service_token"] = json!(reader);
        app.post(path).json(&body).await.assert_status_forbidden();
        let events = history(&env).await;
        assert_eq!(events.len(), before + 1);
        assert_eq!(events[0].outcome, Outcome::Denied);
        assert_eq!(archived(&events[0], &operation), None);

        body["service_token"] = json!("test-token");
        app.post(path).json(&body).await.assert_status_ok();
        let events = history(&env).await;
        assert_eq!(events.len(), before + 3);
        assert_eq!(events[1].outcome, Outcome::Requested);
        assert_eq!(events[0].outcome, Outcome::Applied);
        assert_eq!(events[0].request_id, events[1].request_id);
        assert_eq!(
            archived(&events[0], &operation),
            Some((2, 2, names.map(String::from).to_vec()))
        );

        // Nothing left to archive.
        app.post(path).json(&body).await.assert_status_ok();
        assert_eq!(history(&env).await.len(), before + 3);
    }
}

#[tokio::test]
async fn archiving_that_stops_halfway_names_what_was_done() {
    let (env, app) = setup().await;
    let syncs = publish_artifacts(&app).await;
    for (collection, key) in [("schemas", "name"), ("prompts", "slug")] {
        env.db
            .run_command(doc! {"collMod":collection, "validator":{key:{"$ne":"ops/b"}}})
            .await
            .unwrap();
    }
    for (path, body, operation, names) in syncs {
        app.post(path)
            .json(&body)
            .await
            .assert_status_internal_server_error();
        let events = history(&env).await;
        assert_eq!(events[0].outcome, Outcome::Unknown);
        assert_eq!(
            archived(&events[0], &operation),
            Some((1, 2, vec![names[0].to_string()]))
        );
    }
}

#[tokio::test]
async fn nothing_is_archived_when_the_request_cannot_be_recorded() {
    let (env, app) = setup().await;
    let syncs = publish_artifacts(&app).await;
    env.db
        .run_command(doc! {"collMod":"audit_events", "validator":{"outcome":{"$ne":"requested"}}})
        .await
        .unwrap();
    for (path, body, ..) in syncs {
        app.post(path)
            .json(&body)
            .await
            .assert_status_internal_server_error();
    }
    for name in ["ops/a", "ops/b"] {
        let schema = env.schema_repo.find_by_name(name).await.unwrap().unwrap();
        assert!(!schema.versions[0].is_archived);
        let prompt = env.prompt_repo.find_by_slug(name).await.unwrap().unwrap();
        assert!(!prompt.is_archived);
    }
}
