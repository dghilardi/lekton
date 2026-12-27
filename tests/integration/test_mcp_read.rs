//! Reading documents through MCP: whole, by section, and as a paged list.

use crate::common;
use crate::test_feedback_mcp::{document, mcp_server_with, pat, rpc};
use crate::test_mcp_protocol::structured;

use lekton::db::models::Document;
use serde_json::{json, Value};

const BODY: &str = "# Deploy\n\nIntro.\n\n## Setup\n\nSee [errors](./errors.md#codes).\n\n\
    ### Ports\n\n80\n\n## Rollback\n\nUndo.\n";

/// The text a tool returned, or the JSON-RPC error code.
async fn text(
    server: &axum_test::TestServer,
    token: &str,
    tool: &str,
    args: Value,
) -> Result<String, i64> {
    let params = json!({ "name": tool, "arguments": args });
    let reply = rpc(server, token, "tools/call", params).await;
    match reply["error"]["code"].as_i64() {
        Some(code) => Err(code),
        None => Ok(reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .to_string()),
    }
}

#[tokio::test]
async fn documents_are_read_whole_or_by_section_within_the_callers_access() {
    let env = common::TestEnv::start().await;
    let server = mcp_server_with(&env, None, env.app_state.features);
    let token = pat(&env, "reader", false).await;

    for doc in [
        document("deploy", "docs"),
        document("errors", "docs"),
        Document {
            access_level: "internal".into(),
            ..document("internal", "docs")
        },
        Document {
            is_draft: true,
            ..document("draft", "docs")
        },
        Document {
            is_archived: true,
            ..document("archived", "docs")
        },
    ] {
        env.storage
            .put_object(&doc.s3_key, BODY.as_bytes().to_vec())
            .await
            .unwrap();
        env.repo.create_or_update(doc).await.unwrap();
    }

    // The slug or its URI, with or without the fragment a link can carry. The
    // link in the page points at the other page, as in `resources/read`.
    let resource = rpc(
        &server,
        &token,
        "resources/read",
        json!({ "uri": "lekton://docs/deploy" }),
    )
    .await;
    let whole = resource["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(whole.contains("(lekton://docs/errors#codes)"), "{whole}");
    for slug in [
        "deploy",
        "lekton://docs/deploy",
        "lekton://docs/deploy#setup",
    ] {
        let read = text(&server, &token, "read_document", json!({ "slug": slug })).await;
        assert_eq!(read.as_deref(), Ok(whole));
    }

    let outline = text(
        &server,
        &token,
        "get_document_outline",
        json!({ "slug": "deploy" }),
    )
    .await
    .unwrap();
    let outline: Value = serde_json::from_str(&outline).unwrap();
    let args = json!({ "slug": "deploy" });
    let typed = structured(&server, &token, "get_document_outline", args).await;
    assert_eq!(typed, outline);
    assert_eq!(outline["doc_slug"], "deploy");
    assert_eq!(outline["chars"], whole.chars().count());
    let anchors: Vec<_> = outline["outline"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["level"].as_u64().unwrap(),
                entry["section_anchor"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        anchors,
        [(1, "deploy"), (2, "setup"), (3, "ports"), (2, "rollback")]
    );

    let section = |anchor: &str| {
        let args = json!({ "slug": "deploy", "section_anchor": anchor });
        text(&server, &token, "read_document_section", args)
    };
    assert_eq!(
        section("setup").await.unwrap(),
        "## Setup\n\nSee [errors](lekton://docs/errors#codes).\n\n### Ports\n\n80"
    );
    assert_eq!(section("#ports").await.unwrap(), "### Ports\n\n80");
    assert_eq!(section("nowhere").await, Err(-32602));

    // What the caller cannot read is reported like what does not exist.
    for slug in [
        "internal",
        "draft",
        "archived",
        "missing",
        "",
        "lekton://docs/",
    ] {
        for tool in [
            "read_document",
            "get_document_outline",
            "read_document_section",
        ] {
            let args = json!({ "slug": slug, "section_anchor": "setup" });
            let read = text(&server, &token, tool, args).await;
            assert_eq!(read, Err(-32602), "{tool} {slug:?}");
        }
    }
    let admin = pat(&env, "boss", true).await;
    let args = json!({ "slug": "internal" });
    assert!(text(&server, &admin, "read_document", args).await.is_ok());
}

#[tokio::test]
async fn resources_are_listed_in_pages_by_cursor() {
    let env = common::TestEnv::start().await;
    let server = mcp_server_with(&env, None, env.app_state.features);
    let token = pat(&env, "reader", false).await;
    let mut docs: Vec<Document> = (0..501)
        .map(|i| document(&format!("page-{i:03}"), "docs"))
        .collect();
    docs.push(Document {
        access_level: "internal".into(),
        ..document("page-250-internal", "docs")
    });
    env.db
        .collection("documents")
        .insert_many(docs)
        .await
        .unwrap();

    let first = rpc(&server, &token, "resources/list", json!({})).await["result"].take();
    assert_eq!(first["resources"].as_array().unwrap().len(), 500);
    let cursor = first["nextCursor"].as_str().unwrap();
    let last = rpc(
        &server,
        &token,
        "resources/list",
        json!({ "cursor": cursor }),
    )
    .await["result"]
        .take();
    let left = last["resources"].as_array().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["uri"], "lekton://docs/page-500");
    assert!(last.get("nextCursor").is_none(), "{last}");

    let invalid = rpc(
        &server,
        &token,
        "resources/list",
        json!({ "cursor": "not-a-cursor" }),
    )
    .await;
    assert_eq!(invalid["error"]["code"], -32602);
}
