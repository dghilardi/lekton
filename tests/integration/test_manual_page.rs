use crate::common;

use lekton::editor::component::{load_editor_page, save_editor_page, EditorPageInput};

fn input(
    slug: &str,
    title: &str,
    content: &str,
    access_level: &str,
    parent: Option<&str>,
    order: u32,
) -> EditorPageInput {
    EditorPageInput {
        slug: slug.to_string(),
        title: title.to_string(),
        content: content.to_string(),
        access_level: access_level.to_string(),
        parent_slug: parent.map(str::to_string),
        order,
    }
}

/// Save as the user `writer`, without search and RAG.
async fn save(
    env: &common::TestEnv,
    input: EditorPageInput,
) -> Result<String, lekton::error::AppError> {
    save_editor_page(
        env.repo.as_ref(),
        env.asset_repo.as_ref(),
        env.document_revision_repo.as_ref(),
        10,
        None,
        None,
        None,
        env.storage.as_ref(),
        "writer",
        input,
    )
    .await
}

/// Full hand-authored-page flow exercised against real MongoDB + MinIO:
/// create a page, load it for editing, then edit its body and metadata.
#[tokio::test]
async fn create_then_edit_hand_authored_page() {
    let env = common::TestEnv::start().await;
    let slug = format!("guides/manual-{}", uuid::Uuid::new_v4());

    // Nothing exists yet -> creation mode.
    let before = load_editor_page(env.repo.as_ref(), env.storage.as_ref(), &slug)
        .await
        .unwrap();
    assert!(before.is_none(), "no page should exist before creation");

    // Create.
    save(
        &env,
        input(
            &slug,
            "Manual Page",
            "<h1>Manual Page</h1><p>First draft.</p>",
            "public",
            Some("guides"),
            2,
        ),
    )
    .await
    .unwrap();

    // It is a hand-authored (web-editor) page with the given metadata.
    let doc = env.repo.find_by_slug(&slug).await.unwrap().unwrap();
    assert_eq!(doc.service_owner, "web-editor");
    assert_eq!(doc.source_id, None);
    assert_eq!(doc.access_level, "public");
    assert_eq!(doc.parent_slug.as_deref(), Some("guides"));
    assert_eq!(doc.order, 2);

    // The editor can load it back for editing.
    let loaded = load_editor_page(env.repo.as_ref(), env.storage.as_ref(), &slug)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded.title, "Manual Page");
    assert_eq!(loaded.access_level, "public");
    assert!(loaded.html.contains("First draft."));

    // Edit: change the body and the metadata the form owns.
    save(
        &env,
        input(
            &slug,
            "Manual Page v2",
            "<h1>Manual Page</h1><p>Revised.</p>",
            "internal",
            None,
            5,
        ),
    )
    .await
    .unwrap();

    let edited = load_editor_page(env.repo.as_ref(), env.storage.as_ref(), &slug)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(edited.title, "Manual Page v2");
    assert_eq!(edited.access_level, "internal");
    assert_eq!(edited.parent_slug, None);
    assert_eq!(edited.order, 5);
    assert!(edited.html.contains("Revised."));
    assert!(
        !edited.html.contains("First draft."),
        "the body should be overwritten on edit"
    );
}

/// A page keeps its Markdown until its body is edited, and every body that is
/// replaced, from the editor or by an import, stays in the page's history.
#[tokio::test]
async fn saving_keeps_the_markdown_and_the_replaced_bodies() {
    let env = common::TestEnv::start().await;
    let slug = format!("guides/history-{}", uuid::Uuid::new_v4());
    let table = "# Ports\n\n| Service | Port |\n|---|---|\n| api | 3000 |\n\n<!-- ask ops -->";
    save(&env, input(&slug, "Ports", table, "public", None, 0))
        .await
        .unwrap();
    let mut doc = env.repo.find_by_slug(&slug).await.unwrap().unwrap();
    doc.summary = Some("Which service listens where.".into());
    env.repo.create_or_update(doc.clone()).await.unwrap();

    // The editor gets the source, and in the rendering what only it can keep.
    let loaded = load_editor_page(env.repo.as_ref(), env.storage.as_ref(), &slug)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded.source, table);
    assert!(loaded.html.contains("<table>") && loaded.html.contains("<!-- ask ops -->"));

    // Only the title changes: same body, nothing to keep.
    save(&env, input(&slug, "Ports in use", table, "public", None, 0))
        .await
        .unwrap();
    let history = || env.document_revision_repo.list_by_slug(&slug);
    assert!(history().await.unwrap().is_empty());
    let body = env.storage.get_object(&doc.s3_key).await.unwrap().unwrap();
    assert_eq!(body, table.as_bytes());
    let doc = env.repo.find_by_slug(&slug).await.unwrap().unwrap();
    assert_eq!(doc.title, "Ports in use");
    assert_eq!(doc.summary.as_deref(), Some("Which service listens where."));

    save(
        &env,
        input(&slug, "Ports", "<p>Gone</p>", "public", None, 0),
    )
    .await
    .unwrap();
    let revisions = history().await.unwrap();
    assert_eq!(revisions.len(), 1);
    assert_eq!(revisions[0].updated_by, "writer");
    let kept = env.storage.get_object(&revisions[0].s3_key).await.unwrap();
    assert_eq!(kept.as_deref(), Some(table.as_bytes()));

    // A source that takes the page over does not lose the editor's version.
    env.server()
        .post("/api/v1/ingest")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "slug": slug,
            "source_path": "docs/ports.md",
            "source_id": "test-source",
            "title": "Ports",
            "content": "# Ports",
            "access_level": "public",
            "service_owner": "test-team",
            "order": 0,
            "is_hidden": false
        }))
        .await
        .assert_status_ok();
    let revisions = history().await.unwrap();
    assert_eq!(revisions.len(), 2);
    let kept = env.storage.get_object(&revisions[0].s3_key).await.unwrap();
    assert_eq!(kept.as_deref(), Some(b"<p>Gone</p>".as_slice()));
}

/// Pages managed by an external source (ingest / lekton-sync) carry a
/// `source_id` and must stay read-only in the editor: both loading and saving
/// over them must fail.
#[tokio::test]
async fn editor_refuses_externally_managed_pages() {
    let env = common::TestEnv::start().await;
    let server = env.server();
    let slug = format!("synced-{}", uuid::Uuid::new_v4());

    server
        .post("/api/v1/ingest")
        .json(&serde_json::json!({
            "service_token": "test-token",
            "slug": slug,
            "source_path": format!("docs/{}.md", slug),
            "source_id": "test-source",
            "title": "Synced",
            "content": "# Synced\n\nManaged externally.",
            "access_level": "public",
            "service_owner": "test-team",
            "order": 0,
            "is_hidden": false
        }))
        .await;

    let load = load_editor_page(env.repo.as_ref(), env.storage.as_ref(), &slug).await;
    assert!(load.is_err(), "loading a managed page must error");

    let save = save(
        &env,
        input(&slug, "Hijack", "<p>nope</p>", "public", None, 0),
    )
    .await;
    assert!(save.is_err(), "saving over a managed page must error");
}
