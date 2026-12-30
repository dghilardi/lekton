use crate::common;

#[tokio::test]
async fn sync_identifies_new_docs_to_upload() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    // Server has no docs. Client sends one.
    let response = server
        .post("/api/v1/sync")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "source_id": "test-source",
            "documents": [
                { "slug": "docs/new", "source_path": "docs/new.md", "content_hash": "sha256:abc" }
            ],
            "archive_missing": false
        }))
        .await;

    let body: serde_json::Value = response.json();
    let to_upload = body["to_upload"].as_array().unwrap();
    let unchanged = body["unchanged"].as_array().unwrap();
    let to_archive = body["to_archive"].as_array().unwrap();

    assert_eq!(to_upload.len(), 1);
    assert_eq!(to_upload[0]["source_path"], "docs/new.md");
    assert_eq!(to_upload[0]["actual_slug"], "docs/new");
    assert!(unchanged.is_empty());
    assert!(to_archive.is_empty());
}

#[tokio::test]
async fn sync_identifies_unchanged_docs() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let slug = format!("sync-unchanged-{}", uuid::Uuid::new_v4());
    env.ingest(&server, &slug, "Doc", "# Content", "public")
        .await;

    // Get the stored content hash
    let doc = env.repo.find_by_slug(&slug).await.unwrap().unwrap();
    let hash = doc.content_hash.unwrap();

    let response = server
        .post("/api/v1/sync")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "source_id": "test-source",
            "documents": [
                { "slug": slug, "source_path": format!("docs/{}.md", slug), "content_hash": hash }
            ],
            "archive_missing": false
        }))
        .await;

    let body: serde_json::Value = response.json();
    assert_eq!(body["unchanged"].as_array().unwrap().len(), 1);
    assert!(body["to_upload"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn sync_identifies_changed_docs() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let slug = format!("sync-changed-{}", uuid::Uuid::new_v4());
    env.ingest(&server, &slug, "Doc", "# Original", "public")
        .await;

    let response = server
        .post("/api/v1/sync")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "source_id": "test-source",
            "documents": [
                { "slug": slug, "source_path": format!("docs/{}.md", slug), "content_hash": "sha256:different" }
            ],
            "archive_missing": false
        }))
        .await;

    let body: serde_json::Value = response.json();
    assert_eq!(body["to_upload"].as_array().unwrap().len(), 1);
    assert!(body["unchanged"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn sync_identifies_docs_to_archive() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let slug_keep = format!("sync-keep-{}", uuid::Uuid::new_v4());
    let slug_remove = format!("sync-remove-{}", uuid::Uuid::new_v4());

    env.ingest(&server, &slug_keep, "Keep", "# Keep", "public")
        .await;
    env.ingest(&server, &slug_remove, "Remove", "# Remove", "public")
        .await;

    let doc = env.repo.find_by_slug(&slug_keep).await.unwrap().unwrap();
    let hash = doc.content_hash.unwrap();

    // Only send slug_keep; slug_remove is missing from client
    let response = server
        .post("/api/v1/sync")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "source_id": "test-source",
            "documents": [
                { "slug": slug_keep, "source_path": format!("docs/{}.md", slug_keep), "content_hash": hash }
            ],
            "archive_missing": false
        }))
        .await;

    let body: serde_json::Value = response.json();
    let to_archive: Vec<String> = body["to_archive"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert!(to_archive.contains(&slug_remove));
}

#[tokio::test]
async fn sync_archive_missing_sets_flag() {
    use lekton::db::audit_repository::{AuditDetails, AuditFilter, AuditKind, Outcome};

    let env = common::TestEnv::start().await;
    let server = env.server();

    let slug_keep = format!("sync-arch-keep-{}", uuid::Uuid::new_v4());
    let slug_archive = format!("sync-arch-gone-{}", uuid::Uuid::new_v4());

    env.ingest(&server, &slug_keep, "Keep", "# Keep", "public")
        .await;
    env.ingest(&server, &slug_archive, "Gone", "# Gone", "public")
        .await;

    let doc = env.repo.find_by_slug(&slug_keep).await.unwrap().unwrap();
    let hash = doc.content_hash.unwrap();

    let token = env
        .create_service_token("docs-ci", vec!["*".into()], true)
        .await;
    let mut request = serde_json::json!({
        "service_token": token,
        "source_id": "test-source",
        "documents": [
            { "slug": slug_keep, "source_path": format!("docs/{}.md", slug_keep), "content_hash": hash }
        ],
        "archive_missing": true,
        "dry_run": true
    });
    server
        .post("/api/v1/sync")
        .json(&request)
        .await
        .assert_status_ok();
    assert!(
        !env.repo
            .find_by_slug(&slug_archive)
            .await
            .unwrap()
            .unwrap()
            .is_archived
    );
    request["dry_run"] = false.into();
    server
        .post("/api/v1/sync")
        .json(&request)
        .await
        .assert_status_ok();

    // Verify archived flag
    let archived = env.repo.find_by_slug(&slug_archive).await.unwrap().unwrap();
    assert!(archived.is_archived, "Missing doc should be archived");

    let kept = env.repo.find_by_slug(&slug_keep).await.unwrap().unwrap();
    assert!(!kept.is_archived, "Kept doc should not be archived");

    let events = env
        .app_state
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
        .events;
    assert_eq!(events.len(), 6, "two ingests and one real sync");
    let applied = &events[0];
    let requested = &events[1];
    assert_eq!(requested.outcome, Outcome::Requested);
    assert_eq!(applied.outcome, Outcome::Applied);
    assert_eq!(applied.request_id, requested.request_id);
    assert!(uuid::Uuid::parse_str(&applied.actor_id).is_ok());
    assert_eq!(applied.actor_id, requested.actor_id);
    let AuditDetails::Publication { publication } = &applied.details else {
        panic!("expected publication details");
    };
    assert_eq!(publication.source_id.as_deref(), Some("test-source"));
    let counts = publication.counts.as_ref().unwrap();
    assert_eq!(
        (counts.unchanged, counts.archived, counts.archive_candidates),
        (1, 1, 1)
    );
    let encoded = serde_json::to_string(&events).unwrap();
    assert!(!encoded.contains(request["service_token"].as_str().unwrap()));
    assert!(!encoded.contains("docs-ci"));
}

#[tokio::test]
async fn sync_with_scoped_token() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let raw = env
        .create_service_token("sync-scoped", vec!["sync-ns/*".to_string()], true)
        .await;

    // Ingest a doc with the legacy token first
    let slug = format!("sync-ns/doc-{}", uuid::Uuid::new_v4());
    env.ingest(&server, &slug, "Doc", "# Doc", "public").await;

    let doc = env.repo.find_by_slug(&slug).await.unwrap().unwrap();
    let hash = doc.content_hash.unwrap();

    // Sync with scoped token
    let response = server
        .post("/api/v1/sync")
        .json(&serde_json::json!({
            "service_token": raw,
            "source_id": "test-source",
            "documents": [
                { "slug": slug, "source_path": format!("docs/{}.md", slug), "content_hash": hash }
            ],
            "archive_missing": false
        }))
        .await;

    let body: serde_json::Value = response.json();
    assert_eq!(body["unchanged"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn sync_rejects_out_of_scope_slug() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();

    let raw = env
        .create_service_token("sync-scope-reject", vec!["allowed/*".to_string()], true)
        .await;

    let response = server
        .post("/api/v1/sync")
        .json(&serde_json::json!({
            "service_token": raw,
            "source_id": "test-source",
            "documents": [
                { "slug": "forbidden/doc", "source_path": "docs/forbidden/doc.md", "content_hash": "sha256:abc" }
            ],
            "archive_missing": false
        }))
        .await;

    response.assert_status_forbidden();
}

#[tokio::test]
async fn sync_rejects_invalid_token() {
    let env = common::TestEnv::start().await;
    let server = env.server_permissive();

    let response = server
        .post("/api/v1/sync")
        .json(&serde_json::json!({
            "service_token": "invalid-token",
            "source_id": "test-source",
            "documents": [],
            "archive_missing": false
        }))
        .await;

    response.assert_status_unauthorized();
}

#[tokio::test]
async fn sync_and_ingest_update_attribution_without_a_new_document_revision() {
    use lekton::db::provenance::ProvenanceKey;
    use serde_json::json;

    let env = common::TestEnv::start().await;
    let server = env.server();
    let slug = "provenance/guide";
    let key = ProvenanceKey {
        source_id: "test-source".into(),
        source_path: "docs/provenance/guide.md".into(),
        release: None,
    };
    env.ingest(&server, slug, "Doc", "# Same content", "public")
        .await;
    let original = env.repo.find_by_slug(slug).await.unwrap().unwrap();

    let mut ingest = json!({
        "service_token": "test-token", "source_id": key.source_id,
        "source_path": key.source_path, "slug": slug, "title": "Doc",
        "summary": original.summary, "access_level": "public", "service_owner": "test-team",
        "content": "# Same content", "tags": ["test"],
        "provenance": { "mode": "replace", "attribution": {
            "source": { "type": "git", "revision": "a".repeat(40) }, "authors": ["Elena Rossi"],
            "changes": [{ "revision": "b".repeat(40), "author": 0 }],
            "spans": [{ "from": 1, "to": 2, "change": 0 }]
        }}
    });
    let mut sync = json!({
        "service_token": "test-token", "source_id": key.source_id,
        "documents": [{ "slug": slug, "source_path": key.source_path,
            "content_hash": original.content_hash,
            "provenance": { "mode": "replace", "digest": "no-map-on-server-yet" }
        }]
    });
    let response = server.post("/api/v1/sync").json(&sync).await;
    response.assert_status_ok();
    assert_eq!(
        response.json::<serde_json::Value>()["to_upload"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    for expected_changed in [true, false] {
        let response = server.post("/api/v1/ingest").json(&ingest).await;
        response.assert_status_ok();
        assert_eq!(
            response.json::<serde_json::Value>()["changed"],
            expected_changed
        );
    }
    let record = env.repo.find_provenance(&key).await.unwrap().unwrap();
    assert_eq!(record.attribution.authors, ["Elena Rossi"]);
    sync["documents"][0]["provenance"]["digest"] = json!(record.fingerprint.digest);
    let response = server.post("/api/v1/sync").json(&sync).await;
    response.assert_status_ok();
    assert_eq!(
        response.json::<serde_json::Value>()["unchanged"],
        json!([key.source_path])
    );
    let after = env.repo.find_by_slug(slug).await.unwrap().unwrap();
    assert_eq!(original.last_updated, after.last_updated);
    assert!(env
        .document_revision_repo
        .list_by_slug(slug)
        .await
        .unwrap()
        .is_empty());

    ingest.as_object_mut().unwrap().remove("provenance");
    server
        .post("/api/v1/ingest")
        .json(&ingest)
        .await
        .assert_status_ok();
    assert!(env.repo.find_provenance(&key).await.unwrap().is_some());

    ingest["provenance"] = json!({ "mode": "clear" });
    server
        .post("/api/v1/ingest")
        .json(&ingest)
        .await
        .assert_status_ok();
    assert!(env.repo.find_provenance(&key).await.unwrap().is_none());
}
