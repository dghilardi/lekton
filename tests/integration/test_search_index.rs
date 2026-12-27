/// Integration tests for the Meilisearch index primitives (listing, task
/// outcomes) against the shared Meilisearch container.
#[cfg(feature = "ssr")]
mod search_index {
    use crate::common::{meili_url, unique_name};
    use lekton::rag::service::AttachmentPage;
    use lekton::search::attachment_search::{
        page_id, page_preview, AttachmentSearchService, MeilisearchAttachmentService,
    };
    use lekton::search::client::{slug_to_id, MeilisearchService, SearchDocument, SearchService};

    fn search_doc(slug: &str) -> SearchDocument {
        SearchDocument {
            id: slug_to_id(slug),
            slug: slug.to_string(),
            title: slug.to_string(),
            access_level: "public".to_string(),
            is_draft: false,
            service_owner: "team".to_string(),
            tags: vec![],
            content_preview: "preview".to_string(),
            content: "preview".to_string(),
            last_updated: 0,
            source_id: None,
            release: None,
        }
    }

    /// Meilisearch applies writes asynchronously; poll until `check` holds.
    async fn eventually<F, Fut>(mut check: F)
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        for _ in 0..100 {
            if check().await {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("condition not reached in time");
    }

    #[tokio::test]
    async fn lists_every_indexed_slug_and_attachment_key() {
        let search = MeilisearchService::new(meili_url(), None::<String>)
            .unwrap()
            .with_index_name(unique_name());
        let attachments = MeilisearchAttachmentService::new(meili_url(), None::<String>)
            .unwrap()
            .with_index_name(unique_name());

        // Nothing written yet: the indexes do not exist, which lists as empty.
        assert!(search.list_indexed_slugs().await.unwrap().is_empty());
        assert!(attachments
            .list_indexed_attachment_keys()
            .await
            .unwrap()
            .is_empty());

        search.configure_index().await.unwrap();
        attachments.configure_index().await.unwrap();
        for slug in ["docs/a", "docs/b/c"] {
            search.index_document(&search_doc(slug)).await.unwrap();
        }
        let pages = [
            AttachmentPage {
                page_number: Some(1),
                text: "page one".to_string(),
            },
            AttachmentPage {
                page_number: Some(2),
                text: "page two".to_string(),
            },
        ];
        attachments
            .index_pages("x.pdf", "x.pdf", "docs/a", "A", &pages, &[])
            .await
            .unwrap();

        eventually(|| async {
            let mut slugs = search.list_indexed_slugs().await.unwrap();
            slugs.sort();
            let keys = attachments.list_indexed_attachment_keys().await.unwrap();
            slugs == ["docs/a", "docs/b/c"] && keys == ["x.pdf"]
        })
        .await;
    }

    #[tokio::test]
    async fn unlinked_attachment_pages_surface_once_a_document_links_them() {
        let attachments = MeilisearchAttachmentService::new(meili_url(), None::<String>)
            .unwrap()
            .with_index_name(unique_name());
        attachments.configure_index().await.unwrap();

        // Extracted before any document referenced the file.
        let pages = [AttachmentPage {
            page_number: Some(1),
            text: "torque wrench calibration".to_string(),
        }];
        attachments
            .index_pages("spec.pdf", "spec.pdf", "", "", &pages, &[])
            .await
            .unwrap();
        eventually(|| async {
            attachments.list_indexed_attachment_keys().await.unwrap() == ["spec.pdf"]
        })
        .await;
        assert!(
            attachments.search("torque", None).await.unwrap().is_empty(),
            "an unlinked page has nowhere to point a hit at"
        );

        attachments
            .update_reference("spec.pdf", "docs/tools", "Tools", &["public".to_string()])
            .await
            .unwrap();
        eventually(|| async {
            let hits = attachments
                .search("torque", Some(&["public".to_string()]))
                .await
                .unwrap();
            hits.len() == 1
                && hits[0].document_slug == "docs/tools"
                && hits[0].document_title == "Tools"
                && hits[0].filename == "spec.pdf"
        })
        .await;
    }

    #[tokio::test]
    async fn attachment_search_finds_page_text_past_the_preview_with_a_snippet() {
        let attachments = MeilisearchAttachmentService::new(meili_url(), None::<String>)
            .unwrap()
            .with_index_name(unique_name());
        attachments.configure_index().await.unwrap();

        let text = format!(
            "{} The torquecode E4711 means the sensor is loose. {} pagetailmarker",
            "Opening filler about the device housing. ".repeat(10),
            "Closing filler about warranty terms. ".repeat(40),
        );
        assert!(text.find("E4711").unwrap() > 300);
        let pages = [AttachmentPage {
            page_number: Some(7),
            text,
        }];
        let public = ["public".to_string()];
        attachments
            .index_pages(
                "manual.pdf",
                "manual.pdf",
                "docs/m",
                "Manual",
                &pages,
                &public,
            )
            .await
            .unwrap();

        let hits = attachments.search("E4711", Some(&public)).await.unwrap();
        assert_eq!(hits.len(), 1, "a term past the preview is searchable");
        let hit = &hits[0];
        assert_eq!(hit.page, Some(7));
        // A snippet around the match, never the whole page.
        assert!(hit.content_preview.contains("E4711"), "{hit:?}");
        assert!(!hit.content_preview.contains("pagetailmarker"), "{hit:?}");
        assert!(
            hit.content_preview.split_whitespace().count() <= 30,
            "{hit:?}"
        );
        let [start, end] = hit.preview_matches[0];
        let matched: String = hit
            .content_preview
            .chars()
            .skip(start)
            .take(end - start)
            .collect();
        assert_eq!(matched, "E4711");

        // Hidden from a reader without the level, as before.
        let internal = ["internal".to_string()];
        assert!(attachments
            .search("E4711", Some(&internal))
            .await
            .unwrap()
            .is_empty());

        // Hybrid discovery: a natural-language question finds the page, under
        // the same visibility.
        let question = "what should I do when the device reports E4711";
        for (levels, found) in [
            (Some(&public[..]), true),
            (None, true),
            (Some(&internal[..]), false),
            (Some(&[][..]), false),
        ] {
            let expected: Vec<_> = found
                .then(|| ("manual.pdf".to_string(), Some(7)))
                .into_iter()
                .collect();
            assert_eq!(
                attachments.discover(question, levels).await.unwrap(),
                expected,
                "{levels:?}"
            );
        }
    }

    /// Pages written before full-text attachment search have no `content`;
    /// the backfill finds exactly those and writes them back whole.
    #[tokio::test]
    async fn preview_only_pages_are_listed_and_can_gain_their_text() {
        let index = unique_name();
        let attachments = MeilisearchAttachmentService::new(meili_url(), None::<String>)
            .unwrap()
            .with_index_name(&index);
        attachments.configure_index().await.unwrap();
        let public = ["public".to_string()];

        // One attachment indexed today, with full text.
        let pages = [AttachmentPage {
            page_number: Some(1),
            text: "current page".to_string(),
        }];
        attachments
            .index_pages("new.pdf", "new.pdf", "docs/n", "New", &pages, &public)
            .await
            .unwrap();
        assert!(attachments
            .pages_without_text("new.pdf")
            .await
            .unwrap()
            .is_empty());

        // One written by an earlier release: a preview and no `content`.
        let deep = format!("{} E4711", "Opening filler about the device. ".repeat(20));
        let client = meilisearch_sdk::client::Client::new(meili_url(), None::<String>).unwrap();
        let legacy: Vec<serde_json::Value> = [Some(1), Some(2)]
            .into_iter()
            .map(|page| {
                serde_json::json!({
                    "id": page_id("old.pdf", page),
                    "attachment_key": "old.pdf",
                    "filename": "old.pdf",
                    "document_slug": "docs/o",
                    "document_title": "Old",
                    "page": page,
                    "content_preview": page_preview(&deep),
                    "access_levels": public,
                })
            })
            .collect();
        client
            .index(&index)
            .add_documents(&legacy, Some("id"))
            .await
            .unwrap()
            .wait_for_completion(&client, None, None)
            .await
            .unwrap();
        assert!(attachments
            .search("E4711", Some(&public))
            .await
            .unwrap()
            .is_empty());

        let mut missing = attachments.pages_without_text("old.pdf").await.unwrap();
        missing.sort_by_key(|p| p.page);
        assert_eq!(
            missing.iter().map(|p| p.page).collect::<Vec<_>>(),
            [Some(1), Some(2)]
        );
        assert_eq!(missing[0].document_slug, "docs/o");
        assert_eq!(missing[0].access_levels, public);

        missing[0].content = Some(deep.clone());
        missing[1].content = Some(String::new());
        attachments.update_pages(&missing).await.unwrap();

        assert!(attachments
            .pages_without_text("old.pdf")
            .await
            .unwrap()
            .is_empty());
        let hits = attachments.search("E4711", Some(&public)).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(
            (hits[0].page, hits[0].document_slug.as_str()),
            (Some(1), "docs/o")
        );
    }

    /// Pre-create `index` with a primary key the services do not use, so every
    /// write they send (which names `id` as the primary key) is rejected.
    async fn break_index(index: &str) {
        let client = meilisearch_sdk::client::Client::new(meili_url(), None::<String>).unwrap();
        let task = client
            .create_index(index, Some("other"))
            .await
            .unwrap()
            .wait_for_completion(&client, None, None)
            .await
            .unwrap();
        assert!(task.is_success(), "index must not exist yet: {task:?}");
    }

    #[tokio::test]
    async fn a_document_write_meilisearch_rejects_is_reported() {
        let search = MeilisearchService::new(meili_url(), None::<String>)
            .unwrap()
            .with_index_name(unique_name());

        // An id Meilisearch refuses.
        let mut invalid = search_doc("docs/a");
        invalid.id = "not a valid id!".to_string();
        let error = search.index_document(&invalid).await.unwrap_err();
        assert!(error.to_string().contains("rejected indexing"), "{error}");

        // The same write with a valid id goes through.
        let valid = search_doc("docs/a");
        search.index_document(&valid).await.unwrap();
        assert_eq!(search.list_indexed_slugs().await.unwrap(), ["docs/a"]);
    }

    #[tokio::test]
    async fn an_attachment_write_meilisearch_rejects_is_reported() {
        let index = unique_name();
        let attachments = MeilisearchAttachmentService::new(meili_url(), None::<String>)
            .unwrap()
            .with_index_name(&index);
        break_index(&index).await;
        // Let the preliminary delete by attachment_key succeed. The write
        // itself must fail because of the incompatible primary key.
        attachments.configure_index().await.unwrap();

        let pages = [AttachmentPage {
            page_number: Some(1),
            text: "text".to_string(),
        }];
        let error = attachments
            .index_pages("x.pdf", "x.pdf", "docs/a", "A", &pages, &[])
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("rejected indexing attachment"),
            "{error}"
        );
    }
}
