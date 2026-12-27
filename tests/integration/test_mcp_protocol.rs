//! What MCP clients rely on beyond the tools: versions and structured results.

use crate::common;
use crate::test_feedback_mcp::{mcp_server_in_mode, mcp_server_with, pat, rpc};

use axum_test::{TestResponse, TestServer};
use lekton::db::models::{Schema, SchemaEndpoint, SchemaVersion};
use serde_json::{json, Value};

/// Calls a tool and checks that its structured result is the one in the text
/// and has the shape the tool declares. Returns the structured result.
pub async fn structured(server: &TestServer, token: &str, name: &str, args: Value) -> Value {
    let tools = rpc(server, token, "tools/list", json!({})).await;
    let tools = tools["result"]["tools"].as_array().unwrap();
    let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
    let schema = &tool["outputSchema"];

    let params = json!({ "name": name, "arguments": args });
    let result = rpc(server, token, "tools/call", params).await["result"].take();
    let content = result["structuredContent"].clone();
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    // A list is wrapped, and 32-bit scores are printed shorter in the text.
    let text = if text.is_array() {
        json!({ "results": text })
    } else {
        text
    };
    assert_eq!(keys(&text), keys(&content));
    conforms(schema, &content, name);
    content
}

fn keys(value: &Value) -> Vec<String> {
    match value {
        Value::Object(fields) => fields
            .iter()
            .flat_map(|(key, value)| {
                let inner = keys(value).into_iter().map(move |k| format!("{key}.{k}"));
                std::iter::once(key.clone()).chain(inner)
            })
            .collect(),
        Value::Array(items) => items.iter().flat_map(keys).collect(),
        _ => Vec::new(),
    }
}

/// Every required field is there, and every field is declared.
fn conforms(schema: &Value, value: &Value, path: &str) {
    match value {
        Value::Object(fields) => {
            for required in schema["required"].as_array().unwrap() {
                let required = required.as_str().unwrap();
                assert!(fields.contains_key(required), "{path} lacks {required}");
            }
            for (key, value) in fields {
                let declared = &schema["properties"][key];
                assert!(!declared.is_null(), "{path}.{key} is not declared");
                conforms(declared, value, &format!("{path}.{key}"));
            }
        }
        Value::Array(items) => {
            for item in items {
                conforms(&schema["items"], item, path);
            }
        }
        _ => {}
    }
}

#[tokio::test]
async fn schema_searches_rank_the_words_of_a_query_and_hide_what_is_not_readable() {
    let env = common::TestEnv::start().await;
    let server = mcp_server_with(&env, None, env.app_state.features);
    let token = pat(&env, "reader", false).await;

    let endpoint = |method: &str, path: &str, summary: Option<&str>| SchemaEndpoint {
        method: method.into(),
        path: path.into(),
        summary: summary.map(Into::into),
    };
    let version = |level: &str, endpoints: Vec<SchemaEndpoint>| SchemaVersion {
        version: "1.0.0".into(),
        s3_key: "unused".into(),
        status: "stable".into(),
        access_level: level.into(),
        content_hash: None,
        metadata_hash: None,
        is_archived: false,
        endpoints,
    };
    for (name, tags, versions) in [
        (
            "billing-api",
            vec!["payment"],
            vec![version(
                "public",
                vec![
                    endpoint("GET", "/payments", None),
                    endpoint("POST", "/refunds", Some("Create the refund of a payment")),
                    endpoint("POST", "/payments", None),
                    endpoint("DELETE", "/cards/{id}", Some("Forget a card")),
                ],
            )],
        ),
        (
            "payment-internal-api",
            vec![],
            vec![version(
                "internal",
                vec![endpoint("POST", "/payments/void", None)],
            )],
        ),
        (
            "payment-service-api",
            vec![],
            vec![version("public", vec![])],
        ),
    ] {
        env.schema_repo
            .create_or_update(Schema {
                name: name.into(),
                schema_type: "openapi".into(),
                service_owner: "billing-team".into(),
                tags: tags.into_iter().map(String::from).collect(),
                versions,
            })
            .await
            .unwrap();
    }

    let operations = |query: &str, limit: usize| {
        let args = json!({ "query": query, "limit": limit });
        structured(&server, &token, "search_schema_operations", args)
    };
    let names = |found: &Value| -> Vec<String> {
        found["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|operation| format!("{} {}", operation["method"], operation["path"]))
            .map(|name| name.replace('"', ""))
            .collect()
    };
    let expected = ["POST /payments", "POST /refunds", "GET /payments"];
    assert_eq!(names(&operations("create payment", 10).await), expected);
    // The limit keeps the best, not the first.
    assert_eq!(names(&operations("create payment", 1).await), expected[..1]);
    assert!(names(&operations("unknown thing", 10).await).is_empty());

    let schemas = |query: &str| {
        let args = json!({ "query": query });
        structured(&server, &token, "search_schemas", args)
    };
    let found = schemas("payment billing").await;
    let found: Vec<_> = found["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|schema| schema["name"].as_str().unwrap())
        .collect();
    // Both have both words: a name weighs more than a tag or an owner.
    assert_eq!(found, ["billing-api", "payment-service-api"]);
}

async fn post(server: &TestServer, token: &str, version: &str, body: Value) -> TestResponse {
    server
        .post("/mcp")
        .authorization_bearer(token)
        .add_header("accept", "application/json, text/event-stream")
        .add_header("mcp-protocol-version", version)
        .json(&body)
        .await
}

#[tokio::test]
async fn clients_of_a_newer_protocol_are_sent_back_to_the_handshake() {
    let env = common::TestEnv::start().await;
    let token = pat(&env, "reader", false).await;
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} });
    for stateful in [true, false] {
        let server = mcp_server_in_mode(&env, None, env.app_state.features, stateful);
        for version in ["2025-03-26", "2025-06-18", "2025-11-25"] {
            let initialize = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": version,
                    "capabilities": {},
                    "clientInfo": { "name": "test", "version": "1" },
                },
            });
            let answer = post(&server, &token, version, initialize).await;
            answer.assert_status_ok();
            let negotiated = if stateful { version } else { "2025-03-26" };
            let expected = format!("\"protocolVersion\":\"{negotiated}\"");
            assert!(answer.text().contains(&expected), "{stateful} {version}");
        }

        // No handshake, as 2026-07-28 allows: 400 and nothing that looks like
        // an answer in that version.
        let answer = post(&server, &token, "2026-07-28", list.clone()).await;
        answer.assert_status_bad_request();
        assert!(serde_json::from_str::<Value>(&answer.text()).is_err());
    }

    let stateless = mcp_server_with(&env, None, env.app_state.features);
    let answer = post(&stateless, &token, "2025-11-25", list).await;
    answer.assert_status_ok();
}
