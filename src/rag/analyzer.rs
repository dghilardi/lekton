use std::{collections::HashMap, sync::Arc};

use async_openai::types::chat::{
    ChatCompletionRequestMessage, ChatCompletionRequestSystemMessage,
    ChatCompletionRequestSystemMessageContent, ChatCompletionRequestUserMessage,
    ChatCompletionRequestUserMessageContent, CreateChatCompletionRequest,
};
use serde::Deserialize;

use crate::error::AppError;
use crate::rag::client::format_llm_error;
use crate::rag::provider::LlmProvider;
use crate::usage;
use crate::usage::UsageKey;

// ── Types ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Complexity {
    Simple,
    MultiEntity,
    MultiHop,
}

/// Output of the query analyzer stage.
#[derive(Debug, Clone)]
pub struct QueryPlan {
    pub complexity: Complexity,
    /// Atomic sub-queries for parallel retrieval.
    /// Empty when `complexity == Simple` (original query is used directly).
    pub sub_queries: Vec<String>,
    /// What to type in a keyword search to find the answer. Empty when the
    /// analyzer did not run or failed.
    pub keywords: Vec<String>,
}

impl QueryPlan {
    pub fn simple() -> Self {
        Self {
            complexity: Complexity::Simple,
            sub_queries: vec![],
            keywords: vec![],
        }
    }
}

// ── Analyzer ──────────────────────────────────────────────────────────────────

const ANALYZER_SYSTEM: &str = "\
You are a query classifier for a document retrieval system. \
Respond ONLY with a JSON object — no preamble, no explanation, no markdown fences.

Schema:
{
  \"complexity\": \"simple\" | \"multi_entity\" | \"multi_hop\",
  \"sub_queries\": [\"string\"],
  \"keywords\": [\"string\"]
}

Rules:
- Preserve exact product names, API paths and error identifiers verbatim in sub-queries and keywords.
- simple: single entity or concept; one retrieval pass is sufficient. sub_queries must be [].
- multi_entity: multiple independent entities that can be retrieved in parallel. \
  Break the query into 2-4 atomic sub-queries, each targeting one entity.
- multi_hop: answer to one sub-question depends on the previous result. \
  List 2-4 sub-questions in dependency order.
- keywords: always 1-4 searches to type in a keyword search engine. \
  Each one is 1-4 words that a page with the answer contains: names, identifiers, technical terms. \
  Leave out question words, articles and generic verbs. \
  The pages can be in another language: write each search in the language of the query, then in English. \
  Example: \"Wie setze ich mein Passwort zurück?\" gives [\"Passwort zurücksetzen\", \"password reset\"].";

pub struct QueryAnalyzer {
    llm_provider: Arc<LlmProvider>,
    model: String,
    max_tokens: u32,
    headers: HashMap<String, String>,
}

impl QueryAnalyzer {
    pub fn new(
        llm_provider: Arc<LlmProvider>,
        model: String,
        max_tokens: u32,
        headers: HashMap<String, String>,
    ) -> Self {
        Self {
            llm_provider,
            model,
            max_tokens,
            headers,
        }
    }

    /// Classify `query` and return a retrieval plan.
    ///
    /// Falls back to `QueryPlan::simple()` on any LLM or parse error so that
    /// the chat pipeline is never blocked by the analyzer.
    pub async fn classify(&self, key: &UsageKey, query: &str) -> Result<QueryPlan, AppError> {
        let messages = vec![
            ChatCompletionRequestMessage::System(ChatCompletionRequestSystemMessage {
                content: ChatCompletionRequestSystemMessageContent::Text(
                    ANALYZER_SYSTEM.to_string(),
                ),
                name: None,
            }),
            ChatCompletionRequestMessage::User(ChatCompletionRequestUserMessage {
                content: ChatCompletionRequestUserMessageContent::Text(query.to_string()),
                name: None,
            }),
        ];

        let prompt_chars = usage::prompt_chars(&messages);
        let request = CreateChatCompletionRequest {
            messages,
            model: self.model.clone(),
            max_completion_tokens: Some(self.max_tokens),
            stream: Some(false),
            temperature: Some(0.0),
            ..Default::default()
        };

        let client = self
            .llm_provider
            .get_client_with_headers(&self.headers)
            .await?;

        let response = client.chat().create(request).await.map_err(|e| {
            AppError::Internal(format!(
                "query analyzer LLM call failed: {}",
                format_llm_error(&e)
            ))
        })?;

        let reported = response.usage;
        let raw = response
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message.content)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        usage::record_chat(
            key,
            usage::LlmFeature::Analyzer,
            &self.model,
            reported.as_ref(),
            prompt_chars,
            raw.len(),
        );

        tracing::debug!(
            query = %query,
            analyzer_raw = %raw,
            "RAG: query analyzer response"
        );

        Ok(parse_plan(&raw, query))
    }
}

// ── JSON parsing with graceful fallback ───────────────────────────────────────

#[derive(Deserialize)]
struct RawPlan {
    complexity: Complexity,
    #[serde(default)]
    sub_queries: Vec<String>,
    #[serde(default)]
    keywords: Vec<String>,
}

fn parse_plan(raw: &str, original_query: &str) -> QueryPlan {
    // Strip optional markdown code fences that some LLMs add despite instructions.
    let json_str = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    match serde_json::from_str::<RawPlan>(json_str) {
        Ok(mut plan) => {
            plan.sub_queries.retain(|q| !q.trim().is_empty());
            plan.keywords.retain(|k| !k.trim().is_empty());
            let simple = QueryPlan {
                keywords: plan.keywords,
                ..QueryPlan::simple()
            };

            // Validate: simple must have no sub-queries; others must have some.
            match plan.complexity {
                Complexity::Simple => simple,
                Complexity::MultiEntity | Complexity::MultiHop if plan.sub_queries.is_empty() => {
                    tracing::warn!(
                        "analyzer returned {:?} with no sub_queries — falling back to simple",
                        plan.complexity
                    );
                    simple
                }
                complexity => QueryPlan {
                    complexity,
                    sub_queries: plan.sub_queries,
                    ..simple
                },
            }
        }
        Err(e) => {
            tracing::warn!(
                original_query = %original_query,
                error = %e,
                raw_response = %raw,
                "query analyzer parse error — falling back to simple"
            );
            // Preserve original query in simple plan
            QueryPlan::simple()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_simple_plan() {
        let raw = r#"{"complexity":"simple","sub_queries":[]}"#;
        let plan = parse_plan(raw, "what is X?");
        assert_eq!(plan.complexity, Complexity::Simple);
        assert!(plan.sub_queries.is_empty());
    }

    #[test]
    fn parse_multi_entity_plan() {
        let raw = r#"{"complexity":"multi_entity","sub_queries":["config of A","config of B"]}"#;
        let plan = parse_plan(raw, "compare A and B");
        assert_eq!(plan.complexity, Complexity::MultiEntity);
        assert_eq!(plan.sub_queries, vec!["config of A", "config of B"]);
    }

    #[test]
    fn parse_multi_hop_plan() {
        let raw =
            r#"{"complexity":"multi_hop","sub_queries":["what is X?","how does X affect Y?"]}"#;
        let plan = parse_plan(raw, "how does X affect Y?");
        assert_eq!(plan.complexity, Complexity::MultiHop);
        assert_eq!(plan.sub_queries.len(), 2);
    }

    #[test]
    fn keywords_are_kept_for_every_complexity() {
        for complexity in ["simple", "multi_entity"] {
            let raw = format!(
                r#"{{"complexity":"{complexity}","sub_queries":[],"keywords":["CAN bus"," "]}}"#
            );
            assert_eq!(parse_plan(&raw, "q").keywords, ["CAN bus"]);
        }
        let raw = r#"{"complexity":"multi_entity","sub_queries":["a","b"],"keywords":["a b"]}"#;
        assert_eq!(parse_plan(raw, "q").keywords, ["a b"]);
    }

    #[test]
    fn strips_markdown_fences() {
        let raw = "```json\n{\"complexity\":\"simple\",\"sub_queries\":[]}\n```";
        let plan = parse_plan(raw, "q");
        assert_eq!(plan.complexity, Complexity::Simple);
    }

    #[test]
    fn falls_back_on_invalid_json() {
        let plan = parse_plan("not json at all", "q");
        assert_eq!(plan.complexity, Complexity::Simple);
    }

    #[test]
    fn falls_back_when_multi_entity_has_no_sub_queries() {
        let raw = r#"{"complexity":"multi_entity","sub_queries":[]}"#;
        let plan = parse_plan(raw, "q");
        assert_eq!(plan.complexity, Complexity::Simple);
    }
}
