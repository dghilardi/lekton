use crate::common;

#[tokio::test]
async fn ingest_then_search_then_retrieve() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let slug = format!("lifecycle-full-{}", uuid::Uuid::new_v4());
    let keyword = format!("lifecyclekw{}", uuid::Uuid::new_v4().simple());
    let content = format!("# {keyword} Guide\n\nDetailed instructions for the {keyword} process.");

    // 1. Ingest
    env.ingest(
        &server,
        &slug,
        &format!("{keyword} Guide"),
        &content,
        "developer",
    )
    .await;

    env.wait_for_search_indexing().await;

    // 2. Search finds it
    let allowed = [
        "public".to_string(),
        "internal".to_string(),
        "developer".to_string(),
    ];
    let results = env
        .search
        .search(&keyword, Some(&allowed), false)
        .await
        .unwrap();
    assert!(
        results.iter().any(|r| r.slug == slug),
        "Should find the document via search"
    );

    // 3. Content retrievable from S3
    let doc = env.repo.find_by_slug(&slug).await.unwrap().unwrap();
    let stored = env.storage.get_object(&doc.s3_key).await.unwrap().unwrap();
    assert_eq!(String::from_utf8(stored).unwrap(), content);
}

#[tokio::test]
async fn document_hierarchy_navigation() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let prefix = format!("hierarchy-{}", uuid::Uuid::new_v4().simple());
    let parent = format!("{prefix}-parent");
    let child_a = format!("{prefix}-child-a");
    let child_b = format!("{prefix}-child-b");

    // Create parent
    env.ingest(&server, &parent, "Parent Doc", "# Parent", "public")
        .await;

    // Create children with parent_slug and ordering
    server
        .post("/api/v1/ingest")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "slug": child_b,
            "source_path": format!("docs/{}.md", child_b),
            "source_id": "test-source",
            "title": "Child B",
            "content": "# Child B",
            "access_level": "public",
            "service_owner": "test-team",
            "tags": ["test"],
            "parent_slug": parent,
            "order": 2,
            "is_hidden": false
        }))
        .await;

    server
        .post("/api/v1/ingest")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "slug": child_a,
            "source_path": format!("docs/{}.md", child_a),
            "source_id": "test-source",
            "title": "Child A",
            "content": "# Child A",
            "access_level": "public",
            "service_owner": "test-team",
            "tags": ["test"],
            "parent_slug": parent,
            "order": 1,
            "is_hidden": false
        }))
        .await;

    // list_accessible should return them sorted by order
    let docs = env
        .repo
        .list_by_access_levels(None, false, &lekton::versioning::ReleasePins::default())
        .await
        .unwrap();
    let our_docs: Vec<_> = docs
        .iter()
        .filter(|d| d.slug.starts_with(&prefix))
        .collect();

    assert_eq!(our_docs.len(), 3, "Should have parent + 2 children");

    // Children should have correct parent_slug
    let child_a_doc = our_docs.iter().find(|d| d.slug == child_a).unwrap();
    let child_b_doc = our_docs.iter().find(|d| d.slug == child_b).unwrap();
    assert_eq!(child_a_doc.parent_slug.as_deref(), Some(parent.as_str()));
    assert_eq!(child_b_doc.parent_slug.as_deref(), Some(parent.as_str()));

    // Order: child_a (order=1) should come before child_b (order=2)
    let child_a_pos = our_docs.iter().position(|d| d.slug == child_a).unwrap();
    let child_b_pos = our_docs.iter().position(|d| d.slug == child_b).unwrap();
    assert!(
        child_a_pos < child_b_pos,
        "Child A (order=1) should come before Child B (order=2)"
    );
}

#[tokio::test]
async fn hidden_documents_excluded_from_listing() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let visible_slug = format!("visible-{}", uuid::Uuid::new_v4());
    let hidden_slug = format!("hidden-{}", uuid::Uuid::new_v4());

    env.ingest(&server, &visible_slug, "Visible Doc", "# Visible", "public")
        .await;

    server
        .post("/api/v1/ingest")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "slug": hidden_slug,
            "source_path": format!("docs/{}.md", hidden_slug),
            "source_id": "test-source",
            "title": "Hidden Doc",
            "content": "# Hidden",
            "access_level": "public",
            "service_owner": "test-team",
            "tags": ["test"],
            "order": 0,
            "is_hidden": true
        }))
        .await;

    // list_accessible should NOT include the hidden doc
    let docs = env
        .repo
        .list_by_access_levels(None, false, &lekton::versioning::ReleasePins::default())
        .await
        .unwrap();
    let slugs: Vec<&str> = docs.iter().map(|d| d.slug.as_str()).collect();

    assert!(
        slugs.contains(&visible_slug.as_str()),
        "Visible doc should be in listing"
    );
    assert!(
        !slugs.contains(&hidden_slug.as_str()),
        "Hidden doc should NOT be in listing"
    );

    // But it should still be accessible directly
    let hidden = env.repo.find_by_slug(&hidden_slug).await.unwrap();
    assert!(hidden.is_some(), "Hidden doc should be accessible by slug");
}

#[tokio::test]
async fn archived_documents_excluded_from_listing() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let keep_slug = format!("visible-archive-{}", uuid::Uuid::new_v4());
    let archived_slug = format!("archived-listing-{}", uuid::Uuid::new_v4());

    env.ingest(&server, &keep_slug, "Visible Doc", "# Visible", "public")
        .await;
    env.ingest(
        &server,
        &archived_slug,
        "Archived Doc",
        "# Archived",
        "public",
    )
    .await;

    let keep_hash = env
        .repo
        .find_by_slug(&keep_slug)
        .await
        .unwrap()
        .unwrap()
        .content_hash
        .unwrap();

    server
        .post("/api/v1/sync")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "source_id": "test-source",
            "documents": [
                {
                    "slug": keep_slug,
                    "source_path": format!("docs/{}.md", keep_slug),
                    "content_hash": keep_hash
                }
            ],
            "archive_missing": true
        }))
        .await
        .assert_status_ok();

    let docs = env
        .repo
        .list_by_access_levels(
            Some(&["public".to_string()]),
            false,
            &lekton::versioning::ReleasePins::default(),
        )
        .await
        .unwrap();
    let slugs: Vec<&str> = docs.iter().map(|d| d.slug.as_str()).collect();

    assert!(slugs.contains(&keep_slug.as_str()));
    assert!(!slugs.contains(&archived_slug.as_str()));
}

#[tokio::test]
async fn backlink_graph_consistency() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let doc_a = format!("backlink-a-{}", uuid::Uuid::new_v4());
    let doc_b = format!("backlink-b-{}", uuid::Uuid::new_v4());
    let doc_c = format!("backlink-c-{}", uuid::Uuid::new_v4());

    // Create target documents B and C
    env.ingest(&server, &doc_b, "Doc B", "# Doc B", "public")
        .await;
    env.ingest(&server, &doc_c, "Doc C", "# Doc C", "public")
        .await;

    // Create A linking to B
    let content_a_v1 = format!("# Doc A\n\nSee [B](/docs/{}).", doc_b);
    env.ingest(&server, &doc_a, "Doc A", &content_a_v1, "public")
        .await;

    // B should have backlink from A
    let b = env.repo.find_by_slug(&doc_b).await.unwrap().unwrap();
    assert!(
        b.backlinks.contains(&doc_a),
        "B should have backlink from A after first ingest"
    );

    // Update A to link to C instead of B
    let content_a_v2 = format!("# Doc A\n\nSee [C](/docs/{}).", doc_c);
    env.ingest(&server, &doc_a, "Doc A Updated", &content_a_v2, "public")
        .await;

    // B should no longer have backlink from A
    let b = env.repo.find_by_slug(&doc_b).await.unwrap().unwrap();
    assert!(
        !b.backlinks.contains(&doc_a),
        "B should NOT have backlink from A after update. Backlinks: {:?}",
        b.backlinks
    );

    // C should now have backlink from A
    let c = env.repo.find_by_slug(&doc_c).await.unwrap().unwrap();
    assert!(
        c.backlinks.contains(&doc_a),
        "C should have backlink from A after update. Backlinks: {:?}",
        c.backlinks
    );
}

#[tokio::test]
async fn access_level_enforcement() {
    let env = common::TestEnv::start().await;
    let server = env.server();

    let public_slug = format!("acl-public-{}", uuid::Uuid::new_v4());
    let dev_slug = format!("acl-dev-{}", uuid::Uuid::new_v4());
    let arch_slug = format!("acl-arch-{}", uuid::Uuid::new_v4());

    env.ingest(&server, &public_slug, "Public Doc", "# Public", "public")
        .await;
    env.ingest(&server, &dev_slug, "Dev Doc", "# Dev", "developer")
        .await;
    env.ingest(
        &server,
        &arch_slug,
        "Architect Doc",
        "# Architect",
        "architect",
    )
    .await;

    // Public access: only sees public docs
    let public_docs = env
        .repo
        .list_by_access_levels(
            Some(&["public".to_string()]),
            false,
            &lekton::versioning::ReleasePins::default(),
        )
        .await
        .unwrap();
    let public_slugs: Vec<&str> = public_docs.iter().map(|d| d.slug.as_str()).collect();
    assert!(public_slugs.contains(&public_slug.as_str()));
    assert!(!public_slugs.contains(&dev_slug.as_str()));
    assert!(!public_slugs.contains(&arch_slug.as_str()));

    // Developer access: sees public + internal + developer
    let dev_allowed = [
        "public".to_string(),
        "internal".to_string(),
        "developer".to_string(),
    ];
    let dev_docs = env
        .repo
        .list_by_access_levels(
            Some(&dev_allowed),
            false,
            &lekton::versioning::ReleasePins::default(),
        )
        .await
        .unwrap();
    let dev_slugs: Vec<&str> = dev_docs.iter().map(|d| d.slug.as_str()).collect();
    assert!(dev_slugs.contains(&public_slug.as_str()));
    assert!(dev_slugs.contains(&dev_slug.as_str()));
    assert!(!dev_slugs.contains(&arch_slug.as_str()));

    // Admin access (None = no restriction): sees everything
    let admin_docs = env
        .repo
        .list_by_access_levels(None, false, &lekton::versioning::ReleasePins::default())
        .await
        .unwrap();
    let admin_slugs: Vec<&str> = admin_docs.iter().map(|d| d.slug.as_str()).collect();
    assert!(admin_slugs.contains(&public_slug.as_str()));
    assert!(admin_slugs.contains(&dev_slug.as_str()));
    assert!(admin_slugs.contains(&arch_slug.as_str()));
}

#[tokio::test]
async fn reader_only_exposes_attribution_for_visible_matching_content() {
    use axum::{routing::post, Router};
    use lekton::db::provenance::{
        Attribution, DocumentProvenance, LineSpan, ProvenanceFingerprint, ProvenanceKey,
        ProvenanceSource, SourceChange,
    };
    use lekton::db::source_models::DocumentSource;
    use lekton::pages::DocPageData;
    use lekton::server::docs::GetDocHtml;
    use leptos::{prelude::provide_context, server_fn::ServerFn};

    let env = common::TestEnv::start().await;
    lekton::db::migrations::build_plan()
        .run(env.db.clone())
        .await
        .unwrap();
    let slug = "provenance-reader";
    env.ingest(&env.server(), slug, "Guide", "Check the rollout.", "public")
        .await;
    let original = env.repo.find_by_slug(slug).await.unwrap().unwrap();
    let revision = "a".repeat(40);
    let source_id = original.source_id.clone().unwrap();
    env.document_source_repo
        .upsert(DocumentSource {
            id: source_id.clone(),
            display_name: None,
            repo_url: Some("https://github.com/org/docs".into()),
            mainline_branch: None,
            maintainers: vec![],
            description: None,
            review_enabled: false,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        })
        .await
        .unwrap();
    let record = DocumentProvenance {
        key: ProvenanceKey {
            source_id,
            source_path: original.source_path.clone().unwrap(),
            release: None,
        },
        fingerprint: ProvenanceFingerprint {
            content_hash: original.content_hash.clone().unwrap(),
            digest: "fixture".into(),
        },
        attribution: Attribution {
            source: ProvenanceSource::Git {
                revision: revision.clone(),
            },
            authors: vec!["Elena Rossi".into()],
            changes: vec![SourceChange {
                revision: revision.clone(),
                author: 0,
            }],
            spans: vec![LineSpan {
                from: 1,
                to: 2,
                change: 0,
            }],
        },
    };
    env.repo.store_provenance(&record).await.unwrap();

    let mut pinned = original.clone();
    pinned.release = Some("1.0".into());
    pinned.is_latest = false;
    env.repo.create_or_update(pinned).await.unwrap();
    let mut previous = record;
    previous.key.release = Some("1.0".into());
    previous.attribution.authors = vec!["Marco Bianchi".into()];
    env.repo.store_provenance(&previous).await.unwrap();
    env.release_repo
        .register(&previous.key.source_id, "1.0")
        .await
        .unwrap();

    let mut state = env.app_state.clone();
    state.features.doc_versioning = true;
    let router = Router::new().route(
        GetDocHtml::PATH,
        post(move |request| {
            let state = state.clone();
            leptos_axum::handle_server_fns_with_context(
                move || provide_context(state.clone()),
                request,
            )
        }),
    );
    let server = axum_test::TestServer::builder().build(router);
    let read = || server.post(GetDocHtml::PATH).form(&[("slug", slug)]);

    let page = read().await.json::<Option<DocPageData>>().unwrap();
    assert!(page.html.contains("data-lekton-source-change=\"0\""));
    let change = page.changes[0].as_ref().unwrap();
    assert_eq!(change.author, "Elena Rossi");
    assert_eq!(
        change.url.as_deref(),
        Some(format!("https://github.com/org/docs/commit/{revision}").as_str())
    );

    let pinned = server
        .post(GetDocHtml::PATH)
        .content_type("application/x-www-form-urlencoded")
        .text(format!("slug={slug}&pins[0]=test-source%3A1.0"))
        .await;
    pinned.assert_status_ok();
    let pinned = pinned.json::<Option<DocPageData>>().unwrap();
    assert_eq!(pinned.current_release.as_deref(), Some("1.0"));
    assert_eq!(pinned.changes[0].as_ref().unwrap().author, "Marco Bianchi");

    for (access_level, is_draft) in [("developer", false), ("public", true)] {
        let mut hidden = original.clone();
        hidden.access_level = access_level.into();
        hidden.is_draft = is_draft;
        env.repo.create_or_update(hidden).await.unwrap();
        assert!(read().await.json::<Option<DocPageData>>().is_none());
    }
    env.repo.create_or_update(original.clone()).await.unwrap();

    // A changed body can be visible while an import still updates MongoDB.
    env.storage
        .put_object(&original.s3_key, b"Another body.".to_vec())
        .await
        .unwrap();
    let page = read().await.json::<Option<DocPageData>>().unwrap();
    assert!(page.html.contains("Another body."));
    assert!(!page.html.contains("data-lekton-source-change"));
    assert!(page.changes.is_empty());
}
