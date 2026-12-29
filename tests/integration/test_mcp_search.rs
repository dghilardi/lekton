//! MCP `search_documents` over HTTP with the whole retrieval pipeline: real
//! Qdrant, Meilisearch and MongoDB, and a scripted HTTP reranker.

use crate::common;
use crate::test_feedback_mcp::{call, document, mcp_server_with, pat};
use crate::test_mcp_protocol::structured;

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use axum::{routing::post, Json, Router};
use lekton::db::models::{Asset, Document, DocumentReference, ExtractionStatus};
use lekton::error::AppError;
use lekton::rag::{
    embedding::{EmbedPurpose, EmbeddingService},
    reranker::{build_reranker, Reranker},
    retrieval::RetrievalEngine,
    service::AttachmentPage,
    vectorstore::{ChunkPayload, QdrantVectorStore, SourceKind, VectorPoint, VectorStore},
};
use lekton::search::attachment_search::{AttachmentSearchService, MeilisearchAttachmentService};
use lekton::search::client::{slug_to_id, SearchDocument};
use lekton::usage::UsageKey;
use serde_json::{json, Value};
use testcontainers::{
    core::{ContainerPort, Mount, WaitFor},
    runners::AsyncRunner,
    ContainerAsync, GenericImage, ImageExt,
};

const MANUAL: &str = "manuals/pump.pdf";

/// Every query points the same way; the stored vectors set the similarity.
struct FixedEmbedding;

#[async_trait::async_trait]
impl EmbeddingService for FixedEmbedding {
    async fn embed(
        &self,
        _: &UsageKey,
        _: EmbedPurpose,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, AppError> {
        Ok(texts.iter().map(|_| vec![1.0, 0.0]).collect())
    }
}

fn passage(id: u128, slug: &str, text: &str, vector: [f32; 2]) -> VectorPoint {
    VectorPoint {
        id: uuid::Uuid::from_u128(id).to_string(),
        vector: vector.to_vec(),
        payload: ChunkPayload {
            chunk_text: text.into(),
            document_slug: slug.into(),
            document_title: format!("Title of {slug}"),
            source_kind: SourceKind::Document,
            attachment_key: None,
            source_page: None,
            access_levels: vec!["public".into()],
            is_draft: false,
            tags: vec![],
            chunk_index: id as u32,
            section_path: vec!["Troubleshooting".into()],
            section_anchor: "troubleshooting".into(),
            subsection_anchor: None,
            source_id: None,
            release: None,
        },
    }
}

fn manual_page(id: u128, page: u32, text: &str, vector: [f32; 2]) -> VectorPoint {
    let mut point = passage(id, "", text, vector);
    point.payload.document_title = "pump.pdf".into();
    point.payload.source_kind = SourceKind::Attachment;
    point.payload.attachment_key = Some(MANUAL.into());
    point.payload.source_page = Some(page);
    point.payload.section_path.clear();
    point.payload.section_anchor.clear();
    point
}

/// Scores each text by the first marker it contains, and counts the requests.
async fn scripted_reranker(calls: Arc<AtomicUsize>) -> String {
    const SCORES: [(&str, f64); 6] = [
        ("ERR_4711", 0.9),
        ("restart 0", 0.8),
        ("restart 1", 0.7),
        ("restart 2", 0.6),
        ("restart 3", 0.5),
        ("E4711P", 0.4),
    ];
    let app = Router::new().route(
        "/rerank",
        post(move |Json(body): Json<Value>| async move {
            calls.fetch_add(1, Ordering::SeqCst);
            let results: Vec<Value> = body["documents"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    let text = text.as_str().unwrap();
                    let score = SCORES
                        .iter()
                        .find(|(marker, _)| text.contains(marker))
                        .map_or(0.1, |(_, score)| *score);
                    json!({ "index": index, "relevance_score": score })
                })
                .collect();
            Json(json!({ "results": results }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/rerank", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

/// A portal with indexed pages and one attached file, and what searches it.
struct Portal {
    env: common::TestEnv,
    store: Arc<QdrantVectorStore>,
    attachments: Arc<MeilisearchAttachmentService>,
    config: lekton::config::RagConfig,
    reranker: Option<Arc<dyn Reranker>>,
    reranks: Arc<AtomicUsize>,
    _qdrant: ContainerAsync<GenericImage>,
}

impl Portal {
    fn server(&self, include_attachments: bool, with_index: bool) -> axum_test::TestServer {
        let engine = RetrievalEngine::from_rag_config(
            &self.config,
            Arc::new(FixedEmbedding),
            self.store.clone(),
            with_index.then(|| self.env.search.clone()),
            Some(self.attachments.clone()),
            self.reranker.clone(),
            include_attachments,
        );
        let mut features = self.env.app_state.features;
        features.rag = true;
        mcp_server_with(&self.env, Some(Arc::new(engine)), features)
    }
}

fn texts(hits: &Value) -> Vec<&str> {
    hits.as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["text"].as_str().unwrap())
        .collect()
}

async fn portal() -> Portal {
    let env = common::TestEnv::start().await;
    let qdrant = GenericImage::new("qdrant/qdrant", "v1.19.1")
        .with_exposed_port(ContainerPort::Tcp(6334))
        .with_wait_for(WaitFor::message_on_stdout("Qdrant gRPC listening"))
        .with_mount(Mount::tmpfs_mount("/qdrant/storage"))
        .start()
        .await
        .expect("start Qdrant");
    let port = qdrant.get_host_port_ipv4(6334).await.unwrap();
    let store = Arc::new(
        QdrantVectorStore::new(&format!("http://127.0.0.1:{port}"), "mcp-search").unwrap(),
    );
    store.ensure_collection(2).await.unwrap();

    // The nearest passages belong to one page, its copy and pages the caller
    // cannot read. The two that hold the code are the farthest.
    let mut points: Vec<_> = (0..4)
        .map(|i| {
            passage(
                1 + i,
                "guide/restart",
                &format!("How to restart {i} times"),
                [1.0, 0.01 * i as f32],
            )
        })
        .collect();
    points.push(passage(
        10,
        "guide/restart-copy",
        "How to **restart 0** times",
        [1.0, 0.1],
    ));
    points.extend((0..60).map(|i| {
        let text = format!("Unrelated note {i}");
        passage(100 + i, &format!("notes/{i}"), &text, [0.9, 0.4])
    }));
    let mut internal = passage(20, "guide/internal", "ERR_4711 internal", [1.0, 0.0]);
    internal.payload.access_levels = vec!["internal".into()];
    let mut draft = passage(21, "guide/draft", "ERR_4711 draft", [1.0, 0.0]);
    draft.payload.is_draft = true;
    let mut errors = passage(
        30,
        "guide/errors",
        "ERR_4711 means low pressure",
        [-1.0, 0.0],
    );
    errors.payload.section_path.push("Codes".into());
    errors.payload.subsection_anchor = Some("codes".into());
    // Closer to every query than the passage with the code.
    let text = "Codes are printed on the display";
    let mut display = passage(31, "guide/errors", text, [-0.9, 0.1]);
    for point in [&mut internal, &mut draft, &mut errors, &mut display] {
        point.payload.tags = vec!["codes".into(), "pumps".into()];
        point.payload.source_id = Some("handbook".into());
    }
    points.extend([
        internal,
        draft,
        errors,
        display,
        manual_page(40, 7, "Code E4711P: check the valve", [-1.0, 0.0]),
        manual_page(41, 8, "Another page of the manual", [-0.9, 0.0]),
    ]);
    store.upsert_chunks(points).await.unwrap();

    let entry = |slug: &str, level: &str, is_draft: bool| SearchDocument {
        id: slug_to_id(slug),
        slug: slug.into(),
        title: slug.into(),
        access_level: level.into(),
        is_draft,
        service_owner: "team".into(),
        tags: vec!["codes".into(), "pumps".into()],
        content_preview: String::new(),
        content: "The code ERR_4711 means low pressure".into(),
        last_updated: 0,
        source_id: Some("handbook".into()),
        release: None,
    };
    for doc in [
        entry("guide/errors", "public", false),
        entry("guide/internal", "internal", false),
        entry("guide/draft", "public", true),
    ] {
        env.search.index_document(&doc).await.unwrap();
    }
    let attachments = MeilisearchAttachmentService::new(common::meili_url(), None::<String>)
        .unwrap()
        .with_index_name(common::unique_name());
    attachments.configure_index().await.unwrap();
    let page = AttachmentPage {
        page_number: Some(7),
        text: "The code ERR_4711 is E4711P here: check the valve".into(),
    };
    attachments
        .index_pages(
            MANUAL,
            "pump.pdf",
            "guide/errors",
            "Errors",
            &[page],
            &["public".to_string()],
        )
        .await
        .unwrap();

    // The manual is linked by a page the caller reads, by one they do not, by
    // an archived one and by an older release of a readable page.
    for doc in [
        document("guide/errors", "docs"),
        Document {
            access_level: "internal".into(),
            ..document("guide/internal", "docs")
        },
        Document {
            is_archived: true,
            ..document("guide/archived", "docs")
        },
        Document {
            release: Some("2.0".into()),
            ..document("guide/versioned", "docs")
        },
    ] {
        env.repo.create_or_update(doc).await.unwrap();
    }
    env.asset_repo
        .create_or_update(Asset {
            key: MANUAL.into(),
            content_type: "application/pdf".into(),
            size_bytes: 8,
            s3_key: "unused".into(),
            uploaded_at: chrono::Utc::now(),
            uploaded_by: "admin@test.com".into(),
            referenced_by: vec![
                "guide/errors".into(),
                "guide/internal".into(),
                "guide/archived".into(),
                DocumentReference::new("guide/versioned", Some("1.0".into())),
            ],
            content_hash: None,
            extraction_status: ExtractionStatus::Done,
            extraction_error: None,
            extracted_content_hash: None,
            extracted_at: None,
            indexed_chunks: Some(2),
        })
        .await
        .unwrap();
    env.wait_for_search_indexing().await;

    let mut app: lekton::config::AppConfig = config::Config::builder()
        .add_source(config::File::from_str(
            include_str!("../../config/default.toml"),
            config::FileFormat::Toml,
        ))
        .build()
        .unwrap()
        .try_deserialize()
        .unwrap();
    let reranks = Arc::new(AtomicUsize::new(0));
    app.rag.hybrid_search_enabled = true;
    app.rag.reranker_url = scripted_reranker(reranks.clone()).await;
    Portal {
        reranker: build_reranker(&app.rag).await.unwrap(),
        env,
        store,
        attachments: Arc::new(attachments),
        config: app.rag,
        reranks,
        _qdrant: qdrant,
    }
}

#[tokio::test]
async fn search_documents_runs_the_chat_pipeline_and_returns_usable_references() {
    let portal = portal().await;
    let token = pat(&portal.env, "search-reader", false).await;
    let args = json!({ "query": "What does ERR_4711 mean?", "limit": 4 });

    let with_attachments = portal.server(true, true);
    let hits = call(&with_attachments, &token, "search_documents", args.clone())
        .await
        .unwrap();
    // Keyword search finds the two passages with the code, the reranker orders
    // them, the copy is dropped and the restart page keeps two places of four.
    assert_eq!(
        texts(&hits),
        [
            "ERR_4711 means low pressure",
            "How to restart 0 times",
            "How to restart 1 times",
            "Code E4711P: check the valve",
        ]
    );
    assert_eq!(portal.reranks.load(Ordering::SeqCst), 1);

    let page = &hits[0];
    assert_eq!(page["source_kind"], "document");
    assert_eq!(page["doc_slug"], "guide/errors");
    assert_eq!(page["resource_uri"], "lekton://docs/guide/errors");
    assert_eq!(page["section_path"], json!(["Troubleshooting", "Codes"]));
    assert_eq!(page["section_anchor"], "codes");
    // Not in a subsection, or indexed before they were stored.
    assert_eq!(hits[1]["section_anchor"], "troubleshooting");
    assert!(page["score"].as_f64().unwrap() < 0.0);
    assert!((page["rerank_score"].as_f64().unwrap() - 0.9).abs() < 1e-6);

    let file = &hits[3];
    assert_eq!(file["source_kind"], "attachment");
    assert_eq!(file["doc_title"], "pump.pdf");
    assert_eq!(file["attachment_key"], MANUAL);
    assert_eq!(file["source_page"], 7);
    assert_eq!(file["referenced_by"], json!(["lekton://docs/guide/errors"]));
    for absent in ["doc_slug", "resource_uri", "resource_hint"] {
        assert!(file.get(absent).is_none(), "{absent}: {file}");
    }

    let typed = structured(&with_attachments, &token, "search_documents", args).await;
    assert_eq!(typed["results"].as_array().unwrap().len(), 4);

    // With attachment indexing off, chunks left in Qdrant are never returned.
    let without_attachments = portal.server(false, true);
    let hits = call(
        &without_attachments,
        &token,
        "search_documents",
        json!({ "query": "What does ERR_4711 mean?", "limit": 20 }),
    )
    .await
    .unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 20);
    assert!(hits
        .as_array()
        .unwrap()
        .iter()
        .all(|hit| hit["source_kind"] == "document"));
    assert!(!texts(&hits)
        .iter()
        .any(|text| text.contains("internal") || text.contains("draft")));

    let blank = json!({ "query": "  " });
    let error = call(&with_attachments, &token, "search_documents", blank)
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);
}

#[tokio::test]
async fn search_documents_narrows_by_filter_mode_and_section_within_the_callers_access() {
    const CODE: &str = "ERR_4711 means low pressure";
    const DISPLAY: &str = "Codes are printed on the display";
    let portal = portal().await;
    let server = portal.server(true, true);
    let token = pat(&portal.env, "search-reader", false).await;
    let search = |query: &str, mode: &str, filter: &Value| {
        let mut args = filter.clone();
        args["query"] = json!(query);
        args["mode"] = json!(mode);
        call(&server, &token, "search_documents", args)
    };

    // Each filter alone selects the same page. Pages the caller cannot read
    // match it too, and never show.
    for filter in [
        json!({ "tags": ["codes"] }),
        json!({ "tags": ["codes", "unused"] }),
        json!({ "source_id": "handbook" }),
        json!({ "slug_prefix": "guide/e" }),
        json!({
            "tags": ["pumps"],
            "source_id": "handbook",
            "slug_prefix": "guide/",
            "source_kind": "document",
        }),
    ] {
        for mode in ["hybrid", "semantic"] {
            let hits = search("What is ERR_4711?", mode, &filter).await.unwrap();
            assert_eq!(texts(&hits), [CODE, DISPLAY], "{mode} {filter}");
        }
        let hits = search("err_4711", "lexical", &filter).await.unwrap();
        assert_eq!(texts(&hits), [CODE], "lexical {filter}");
    }
    for filter in [
        json!({ "tags": ["unused"] }),
        json!({ "tags": ["codes"], "source_id": "other" }),
        json!({ "slug_prefix": "errors" }),
        // A value cannot close its quotes and widen the search.
        json!({ "slug_prefix": "x\" OR access_level = \"internal" }),
        json!({ "tags": ["x\"] OR slug IN [\"guide/errors"] }),
    ] {
        for mode in ["hybrid", "semantic", "lexical"] {
            let hits = search("ERR_4711", mode, &filter).await.unwrap();
            assert_eq!(hits, json!([]), "{mode} {filter}");
        }
    }
    // Clients that fill in every parameter do not filter by emptiness.
    let blank = json!({ "tags": [""], "source_id": "", "slug_prefix": " " });
    let hits = search("What is ERR_4711?", "hybrid", &blank).await.unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 5);

    let files = json!({ "source_kind": "attachment" });
    let files = search("What is ERR_4711?", "hybrid", &files).await.unwrap();
    assert_eq!(files.as_array().unwrap().len(), 2);
    for file in files.as_array().unwrap() {
        assert_eq!(file["attachment_key"], MANUAL);
    }

    // Lexical: only passages with the words, from pages and files, in the
    // order of the index and without paying for the reranker.
    let reranks = portal.reranks.load(Ordering::SeqCst);
    let everything = json!({});
    let lexical = |query| search(query, "lexical", &everything);
    assert_eq!(
        texts(&lexical("ERR_4711").await.unwrap()),
        [CODE, "Code E4711P: check the valve"]
    );
    let phrase = lexical("\"low pressure\"").await.unwrap();
    assert_eq!(texts(&phrase), [CODE]);
    for absent in ["ERR_4712", "\"pressure low\"", "ERR_4711 unheard"] {
        assert_eq!(lexical(absent).await.unwrap(), json!([]), "{absent}");
    }
    assert_eq!(portal.reranks.load(Ordering::SeqCst), reranks);

    // Both passages of the page belong to one section.
    let section = json!({ "slug_prefix": "guide/errors", "expand_to_section": true });
    let section = search("What is ERR_4711?", "hybrid", &section)
        .await
        .unwrap();
    assert_eq!(texts(&section), [format!("{CODE}\n\n{DISPLAY}")]);
    assert_eq!(section[0]["section_path"], json!(["Troubleshooting"]));
    assert_eq!(section[0]["section_anchor"], "troubleshooting");

    // What cannot be answered is an error the caller can act on.
    let without_index = portal.server(false, false);
    for (server, args) in [
        (
            &server,
            json!({ "query": "x", "source_kind": "attachment", "source_id": "handbook" }),
        ),
        (&server, json!({ "query": "->", "mode": "lexical" })),
        (&without_index, json!({ "query": "x", "mode": "lexical" })),
        (
            &without_index,
            json!({ "query": "x", "source_kind": "attachment" }),
        ),
    ] {
        let error = call(server, &token, "search_documents", args.clone())
            .await
            .unwrap_err();
        assert_eq!(error["code"], -32602, "{args}: {error}");
    }
    let unknown = json!({ "query": "x", "mode": "fuzzy" });
    let error = call(&server, &token, "search_documents", unknown)
        .await
        .unwrap_err();
    assert_eq!(error["isError"], true, "{error}");
}
