use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use async_openai::types::chat::{
    ChatCompletionRequestAssistantMessage, ChatCompletionRequestAssistantMessageContent,
    ChatCompletionRequestMessage, ChatCompletionRequestSystemMessage,
    ChatCompletionRequestSystemMessageContent, ChatCompletionRequestUserMessage,
    ChatCompletionRequestUserMessageContent, ChatCompletionResponseStream,
    ChatCompletionStreamOptions, CompletionUsage, CreateChatCompletionRequest,
    CreateChatCompletionStreamResponse, FinishReason,
};
use chrono::Utc;
use futures::StreamExt;
use uuid::Uuid;

use crate::auth::models::UserContext;
use crate::config::RagConfig;
use crate::db::chat_models::{
    parse_citations, plain_text_line, source_snippet, ChatMessage, ChatMessageStatus, ChatSession,
    SourceReference,
};
use crate::db::chat_repository::ChatRepository;
use crate::error::AppError;
use crate::rag::analyzer::{QueryAnalyzer, QueryPlan};
use crate::rag::client::{bounded_step, format_llm_error};
use crate::rag::embedding::EmbeddingService;
use crate::rag::hyde::HydeService;
use crate::rag::provider::LlmProvider;
use crate::rag::query_rewriter::QueryRewriter;
use crate::rag::reranker::Reranker;
use crate::rag::vectorstore::{SourceKind, VectorSearchResult, VectorStore};
use crate::search::attachment_search::AttachmentSearchService;
use crate::search::client::SearchService;
use crate::usage;
use crate::usage::UsageKey;

/// Maximum number of conversation history messages to include in the prompt.
const MAX_HISTORY_MESSAGES: usize = 20;
/// Upper bound on conversation-history characters forwarded to the LLM prompt.
/// Keeps the most recent turns and drops older context first.
const MAX_HISTORY_PROMPT_CHARS: usize = 8_000;
/// Upper bound on retrieved-document characters forwarded to the LLM prompt.
/// Prevents parent expansion and large chunks from blowing up prompt size.
/// Sized for the default 10 chunks of ~256 tokens with their headers.
const MAX_CONTEXT_PROMPT_CHARS: usize = 20_000;
/// Small hybrid overfetch when no reranker is active. Reranking uses its
/// independent configured candidate limit instead.
const CANDIDATE_MULTIPLIER: usize = 3;
/// Appended to every chat system prompt, whatever template a deployment
/// configures: the numbers match the `[n]` labels of the context documents
/// and the numbers of the sources the UI lists.
const CITATION_INSTRUCTIONS: &str = "\n\nCitations:\n\
- Each context document is numbered in its marker: \"--- BEGIN DOCUMENT [n]: …\". \
After each statement taken from the context, cite the documents that support it \
with their numbers in square brackets, e.g. [1] or [2][3].\n\
- Cite only documents you actually used. Never put citations inside code blocks.\n\
- If the context does not contain the answer, say so and cite nothing.";
/// Upper bound on characters fed to [`ChatService::summarize`], to keep the
/// prompt within the model's context window regardless of input size.
const SUMMARY_INPUT_CHAR_LIMIT: usize = 12_000;
/// System prompt for [`ChatService::summarize`].
const SUMMARY_SYSTEM_PROMPT: &str = "You write concise descriptions of documents \
for an internal knowledge portal. Given the opening text of a document, write a \
2-3 sentence summary of what the document is about. Reply in the same language as \
the document. Output only the summary, with no preamble or formatting.";
/// Appended to a chat answer that stopped at `rag.chat.max_output_tokens`, so
/// the truncation is visible instead of looking like the model trailing off.
const OUTPUT_CAP_NOTICE: &str = "\n\n*(response truncated: output limit reached)*";

/// Build a chat-step completion request, applying the configured output cap.
///
/// Shared by every `ChatService` LLM call so the cap cannot be forgotten at one
/// of the call sites.
fn build_chat_request(
    model: &str,
    messages: Vec<ChatCompletionRequestMessage>,
    stream: bool,
    max_output_tokens: Option<u32>,
) -> CreateChatCompletionRequest {
    CreateChatCompletionRequest {
        messages,
        model: model.to_string(),
        stream: Some(stream),
        // Ask for token usage on the stream. Vertex reports it either way, but
        // OpenAI itself only does when asked, so token accounting does not
        // depend on which provider is configured.
        stream_options: stream.then_some(ChatCompletionStreamOptions {
            include_usage: Some(true),
            include_obfuscation: None,
        }),
        max_completion_tokens: max_output_tokens,
        ..Default::default()
    }
}

/// Orchestrates RAG chat: retrieval, prompt building, and LLM streaming.
pub struct ChatService {
    embedding: Arc<dyn EmbeddingService>,
    vectorstore: Arc<dyn VectorStore>,
    expand_to_parent: bool,
    retrieval_candidate_limit: usize,
    context_chunk_limit: usize,
    /// Optional Meilisearch service used for hybrid search (RRF). `None` when
    /// hybrid search is disabled or Meilisearch is not configured.
    search_service: Option<Arc<dyn SearchService>>,
    /// Lexical search over attachment pages for the hybrid branch. `None` when
    /// attachments are excluded from retrieval or not searchable.
    attachment_search: Option<Arc<dyn AttachmentSearchService>>,
    /// Optional cross-encoder reranker applied after retrieval. `None` when
    /// both URL and Google project are empty.
    reranker: Option<Arc<dyn Reranker>>,
    /// Optional query analyzer for complexity classification and decomposition.
    /// `None` when `analyzer_model` is empty.
    analyzer: Option<QueryAnalyzer>,
    /// Optional HyDE service. When present, each query string is replaced by a
    /// synthetically generated hypothetical document before embedding.
    hyde: Option<HydeService>,
    chat_repo: Arc<dyn ChatRepository>,
    llm_provider: Arc<LlmProvider>,
    chat_model: String,
    chat_headers: HashMap<String, String>,
    /// Cap on generated tokens per chat completion. `None` when
    /// `rag.chat.max_output_tokens` is `0`.
    chat_max_output_tokens: Option<u32>,
    tera: tera::Tera,
    system_template_name: String,
    query_rewriter: Option<QueryRewriter>,
    /// When false, attachment-sourced chunks are filtered out of retrieval
    /// (e.g. the `attachment_indexing` feature is off but old chunks linger).
    include_attachments: bool,
    /// Answers being generated, by session, so their reader can stop them.
    in_flight: InFlightAnswers,
}

/// Stop signals for the answers being generated, one per session.
#[derive(Clone, Default)]
struct InFlightAnswers(Arc<std::sync::Mutex<HashMap<String, Arc<tokio::sync::Notify>>>>);

impl InFlightAnswers {
    fn register(&self, session_id: &str) -> Arc<tokio::sync::Notify> {
        let stop = Arc::new(tokio::sync::Notify::new());
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_string(), stop.clone());
        stop
    }

    /// Removes the entry only if it is still this generation's, so a newer
    /// answer in the same session keeps its own.
    fn finish(&self, session_id: &str, stop: &Arc<tokio::sync::Notify>) {
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map
            .get(session_id)
            .is_some_and(|current| Arc::ptr_eq(current, stop))
        {
            map.remove(session_id);
        }
    }

    fn stop(&self, session_id: &str) -> bool {
        let map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match map.get(session_id) {
            // A stored permit: the generator sees it at its next token even
            // if it is not waiting right now.
            Some(stop) => {
                stop.notify_one();
                true
            }
            None => false,
        }
    }
}

/// Result of a pure retrieval pass (no LLM generation, no chat persistence).
///
/// Returned by [`ChatService::retrieve_only`] and used both by
/// [`ChatService::stream_response`] (which forwards `post_rerank` to the LLM)
/// and by offline tooling such as the `rag-eval` binary, which needs both the
/// pre-rerank and post-rerank candidate sets to compute retrieval metrics.
#[derive(Debug, Clone)]
pub struct RetrievalOutput {
    /// The query string actually used for retrieval (after query rewriting).
    pub retrieval_query: String,
    /// Plan produced by the query analyzer (or [`QueryPlan::simple`] when
    /// the analyzer is disabled or fails).
    pub query_plan: QueryPlan,
    /// The exact set of query strings that was embedded — equal to
    /// standalone query plus up to three unique analyzer subqueries, optionally
    /// replaced with HyDE text for embedding only.
    pub queries_embedded: Vec<String>,
    /// Top-K candidates after vector search, dedup, and (optional) hybrid RRF
    /// — before reranking. Bounded by `retrieval_candidate_limit`; without a
    /// reranker the smaller vector fetches (`context_chunk_limit` per query, or
    /// three times it with hybrid search) usually keep it below that.
    pub pre_rerank: Vec<VectorSearchResult>,
    /// Final context, bounded by `context_chunk_limit` and capped per
    /// document. On reranker failure, it is selected from `pre_rerank` order.
    pub post_rerank: Vec<VectorSearchResult>,
}

/// How much of the retrieval pipeline to run.
///
/// The optional steps — query rewriting, complexity analysis, HyDE and
/// reranking — each cost an extra model call per turn and buy accuracy at the
/// margin. When a caller is nearly out of budget they are the first thing to
/// give up: a plainer answer now is worth more than a refusal in two turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetrievalMode {
    /// Every configured step.
    Full,
    /// Vector search only: no rewriter, analyzer, HyDE, lexical search or reranker.
    Thrifty,
}

impl RetrievalMode {
    fn is_thrifty(self) -> bool {
        self == Self::Thrifty
    }
}

/// A token event yielded by the streaming chat response.
#[derive(Debug, serde::Serialize)]
#[serde(tag = "type")]
pub enum ChatEvent {
    /// First event — carries the session ID.
    #[serde(rename = "session")]
    Session { session_id: String },
    /// Retrieved source references for the in-progress assistant reply.
    #[serde(rename = "sources")]
    Sources { sources: Vec<SourceReference> },
    /// A content delta token.
    #[serde(rename = "delta")]
    Delta { content: String },
    /// Stream finished — carries the saved message ID so the client can
    /// attach feedback to the correct message, and whether the answer is
    /// complete (an interrupted or failed answer can be regenerated).
    #[serde(rename = "done")]
    Done {
        message_id: Option<String>,
        status: ChatMessageStatus,
        /// Source numbers the answer cites (see [`parse_citations`]).
        cited_sources: Vec<u32>,
    },
    /// An error occurred.
    #[serde(rename = "error")]
    Error { message: String },
}

impl ChatService {
    #[allow(clippy::too_many_arguments)]
    pub async fn from_rag_config(
        config: &RagConfig,
        chat_repo: Arc<dyn ChatRepository>,
        embedding: Arc<dyn EmbeddingService>,
        vectorstore: Arc<dyn VectorStore>,
        search_service: Option<Arc<dyn SearchService>>,
        attachment_search: Option<Arc<dyn AttachmentSearchService>>,
        reranker: Option<Arc<dyn Reranker>>,
        include_attachments: bool,
    ) -> Result<Self, AppError> {
        config.validate().map_err(AppError::Internal)?;
        let chat_resolved = config.resolve_chat();
        if chat_resolved.model.is_empty() {
            return Err(AppError::Internal(
                "rag.chat.model (or rag.llm.model) is required for RAG chat".into(),
            ));
        }

        let mut tera = tera::Tera::default();
        let template_name = "system_prompt";
        tera.add_raw_template(template_name, &config.chat.system_prompt_template)
            .map_err(|e| AppError::Internal(format!("invalid system_prompt_template: {e}")))?;

        let hybrid_search_service = if config.hybrid_search_enabled {
            if search_service.is_some() {
                tracing::info!("RAG hybrid search (RRF) enabled");
            } else {
                tracing::warn!(
                    "hybrid_search_enabled = true but Meilisearch is not configured — \
                     falling back to vector-only retrieval"
                );
            }
            search_service
        } else {
            None
        };

        if reranker.is_some() {
            tracing::info!("RAG cross-encoder reranker enabled");
        }

        let analyzer = if let Some(ref step) = config.analyzer {
            let resolved = config.resolve_step(step);
            let provider = Arc::new(LlmProvider::initialize(&resolved).await?);
            tracing::info!(model = %step.model, "RAG query analyzer enabled");
            Some(QueryAnalyzer::new(
                provider,
                step.model.clone(),
                step.max_tokens.unwrap_or(256),
                resolved.headers,
            ))
        } else {
            None
        };

        let hyde = if let Some(ref step) = config.hyde {
            let resolved = config.resolve_step(step);
            let provider = Arc::new(LlmProvider::initialize(&resolved).await?);
            tracing::info!(model = %step.model, "RAG HyDE enabled");
            Some(HydeService::new(
                provider,
                step.model.clone(),
                step.max_tokens.unwrap_or(256),
                resolved.headers,
            ))
        } else {
            None
        };

        let query_rewriter = if let Some(ref step) = config.rewriter {
            let resolved = config.resolve_step(step);
            let provider = Arc::new(LlmProvider::initialize(&resolved).await?);
            tracing::info!(model = %step.model, "RAG query rewriter enabled");
            Some(QueryRewriter::new(
                provider,
                step.model.clone(),
                step.max_tokens.unwrap_or(80),
                resolved.headers,
            ))
        } else {
            None
        };

        let chat_provider = Arc::new(LlmProvider::initialize(&chat_resolved).await?);
        let chat_headers = chat_resolved.headers.clone();
        let chat_model = chat_resolved.model.clone();

        Ok(Self {
            embedding,
            vectorstore,
            expand_to_parent: config.expand_to_parent,
            retrieval_candidate_limit: config.retrieval_candidate_limit,
            context_chunk_limit: config.context_chunk_limit,
            search_service: hybrid_search_service,
            attachment_search: attachment_search.filter(|_| include_attachments),
            reranker,
            analyzer,
            hyde,
            chat_repo,
            llm_provider: chat_provider,
            chat_model,
            chat_headers,
            chat_max_output_tokens: match config.chat.max_output_tokens {
                0 => {
                    tracing::warn!(
                        "rag.chat.max_output_tokens = 0 — chat completions are uncapped"
                    );
                    None
                }
                n => Some(n),
            },
            tera,
            in_flight: InFlightAnswers::default(),
            system_template_name: template_name.to_string(),
            query_rewriter,
            include_attachments,
        })
    }

    /// Generate a short plain-text description of `text` (typically the first
    /// pages of an uploaded document) for use as a document summary.
    ///
    /// Non-streaming, single LLM call. The input is truncated to bound the
    /// prompt; the model is asked to reply in the document's own language.
    pub async fn summarize(
        &self,
        key: &UsageKey,
        plan: Option<&str>,
        text: &str,
    ) -> Result<String, AppError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(AppError::BadRequest(
                "no text available to summarize".into(),
            ));
        }
        let excerpt: String = trimmed.chars().take(SUMMARY_INPUT_CHAR_LIMIT).collect();

        let messages = vec![
            ChatCompletionRequestMessage::System(ChatCompletionRequestSystemMessage {
                content: ChatCompletionRequestSystemMessageContent::Text(
                    SUMMARY_SYSTEM_PROMPT.to_string(),
                ),
                name: None,
            }),
            ChatCompletionRequestMessage::User(ChatCompletionRequestUserMessage {
                content: ChatCompletionRequestUserMessageContent::Text(excerpt),
                name: None,
            }),
        ];

        let _admission = usage::guard::admit(key, plan).await?;
        let prompt_chars = usage::prompt_chars(&messages);
        let request = build_chat_request(
            &self.chat_model,
            messages,
            false,
            self.chat_max_output_tokens,
        );

        let llm_client = self
            .llm_provider
            .get_client_with_headers(&self.chat_headers)
            .await?;
        let response = llm_client.chat().create(request).await.map_err(|e| {
            AppError::Internal(format!("LLM summary failed: {}", format_llm_error(&e)))
        })?;

        let reported = response.usage;
        let summary = response
            .choices
            .into_iter()
            .next()
            .and_then(|c| c.message.content)
            .unwrap_or_default()
            .trim()
            .to_string();

        usage::record_chat(
            key,
            usage::LlmFeature::Summary,
            &self.chat_model,
            reported.as_ref(),
            prompt_chars,
            summary.len(),
        );

        if summary.is_empty() {
            return Err(AppError::Internal("LLM returned an empty summary".into()));
        }
        Ok(summary)
    }

    /// Stream a short plain-text description of `text` as a series of token
    /// strings. Use this instead of [`summarize`] when the caller is behind a
    /// proxy with a short timeout (e.g. GCP Load Balancer at 30 s), because
    /// streaming keeps the connection alive while the model generates.
    pub async fn summarize_stream(
        &self,
        key: &UsageKey,
        plan: Option<&str>,
        text: &str,
    ) -> Result<
        std::pin::Pin<Box<dyn futures::Stream<Item = Result<String, AppError>> + Send>>,
        AppError,
    > {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(AppError::BadRequest(
                "no text available to summarize".into(),
            ));
        }
        let excerpt: String = trimmed.chars().take(SUMMARY_INPUT_CHAR_LIMIT).collect();

        let messages = vec![
            ChatCompletionRequestMessage::System(ChatCompletionRequestSystemMessage {
                content: ChatCompletionRequestSystemMessageContent::Text(
                    SUMMARY_SYSTEM_PROMPT.to_string(),
                ),
                name: None,
            }),
            ChatCompletionRequestMessage::User(ChatCompletionRequestUserMessage {
                content: ChatCompletionRequestUserMessageContent::Text(excerpt),
                name: None,
            }),
        ];

        let admission = usage::guard::admit(key, plan).await?;
        let prompt_chars = usage::prompt_chars(&messages);
        let request = build_chat_request(
            &self.chat_model,
            messages,
            true,
            self.chat_max_output_tokens,
        );

        let llm_client = self
            .llm_provider
            .get_client_with_headers(&self.chat_headers)
            .await?;

        let mut stream = llm_client
            .chat()
            .create_stream(request)
            .await
            .map_err(|e| {
                AppError::Internal(format!(
                    "LLM summary stream creation failed: {}",
                    format_llm_error(&e)
                ))
            })?;

        let model = self.chat_model.clone();
        let key = key.clone();
        let token_stream = async_stream::stream! {
            // Held here, not in the enclosing function: the call is still
            // running for as long as the stream is, so the caller's slot must
            // stay taken until the last chunk.
            let _admission = admission;
            let mut reported = None;
            let mut completion_chars = 0usize;

            while let Some(chunk_result) = stream.next().await {
                match chunk_result {
                    Ok(chunk) => {
                        if let Some(chunk_usage) = &chunk.usage {
                            reported = Some(chunk_usage.clone());
                        }
                        for choice in &chunk.choices {
                            if let Some(content) = &choice.delta.content {
                                if !content.is_empty() {
                                    completion_chars += content.len();
                                    yield Ok(content.clone());
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format_llm_error(&e);
                        tracing::error!("LLM summary stream error: {msg}");
                        // Account for what the provider already generated: an
                        // aborted summary still costs.
                        usage::record_chat(
                            &key,
                            usage::LlmFeature::Summary,
                            &model,
                            reported.as_ref(),
                            prompt_chars,
                            completion_chars,
                        );
                        yield Err(AppError::Internal(format!("LLM error: {msg}")));
                        return;
                    }
                }
            }

            usage::record_chat(
                &key,
                usage::LlmFeature::Summary,
                &model,
                reported.as_ref(),
                prompt_chars,
                completion_chars,
            );
        };

        Ok(Box::pin(token_stream))
    }

    /// Stream a chat response as a series of [`ChatEvent`]s.
    ///
    /// Returns a stream that the caller can forward as SSE.
    #[tracing::instrument(skip(self, user_ctx, user_message), fields(session_id = ?session_id))]
    pub async fn stream_response(
        self: &Arc<Self>,
        user_ctx: &UserContext,
        session_id: Option<String>,
        user_message: String,
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = ChatEvent> + Send>>, AppError> {
        self.stream_turn(user_ctx, session_id, ChatTurn::Ask(user_message))
            .await
    }

    /// Replace the session's last, unfinished answer with a new one.
    ///
    /// The question it answered is asked again without being stored twice.
    /// Only an interrupted or failed answer can be regenerated, and only while
    /// it is still the last message of the session.
    #[tracing::instrument(skip(self, user_ctx), fields(session_id = %session_id))]
    pub async fn regenerate_response(
        self: &Arc<Self>,
        user_ctx: &UserContext,
        session_id: String,
        message_id: String,
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = ChatEvent> + Send>>, AppError> {
        self.stream_turn(user_ctx, Some(session_id), ChatTurn::Regenerate(message_id))
            .await
    }

    /// Stops the answer being generated in one of `user_id`'s sessions. The
    /// part already generated is saved as stopped. `false` when nothing is
    /// being generated there.
    pub async fn stop_answer(&self, user_id: &str, session_id: &str) -> Result<bool, AppError> {
        let owned = self
            .chat_repo
            .get_session(session_id)
            .await?
            .is_some_and(|session| session.user_id == user_id);
        if !owned {
            return Err(AppError::NotFound("Chat session not found".into()));
        }
        Ok(self.in_flight.stop(session_id))
    }

    async fn stream_turn(
        self: &Arc<Self>,
        user_ctx: &UserContext,
        session_id: Option<String>,
        turn: ChatTurn,
    ) -> Result<std::pin::Pin<Box<dyn futures::Stream<Item = ChatEvent> + Send>>, AppError> {
        // 0. Admission control, before any retrieval work is done on the
        //    caller's behalf — a refused turn should cost nothing.
        let admission =
            usage::guard::admit(&user_ctx.usage_key(), user_ctx.budget_plan.as_deref()).await?;

        // A caller near the bottom of their budget gets a cheaper pipeline
        // rather than a refusal — see `RetrievalMode`.
        let mode = if admission.thrifty() {
            RetrievalMode::Thrifty
        } else {
            RetrievalMode::Full
        };

        // 1. Resolve or create session
        let session_id = match session_id {
            Some(id) => {
                // Verify the session exists and belongs to this user
                let session = self
                    .chat_repo
                    .get_session(&id)
                    .await?
                    .ok_or_else(|| AppError::NotFound("Chat session not found".into()))?;
                if session.user_id != user_ctx.user.user_id {
                    return Err(AppError::NotFound("Chat session not found".into()));
                }
                id
            }
            None => {
                let ChatTurn::Ask(question) = &turn else {
                    return Err(AppError::BadRequest(
                        "Regenerating an answer requires a session".into(),
                    ));
                };
                let id = Uuid::new_v4().to_string();
                let title = truncate_title(question);
                let now = Utc::now();
                self.chat_repo
                    .create_session(ChatSession {
                        id: id.clone(),
                        user_id: user_ctx.user.user_id.clone(),
                        title,
                        created_at: now,
                        updated_at: now,
                    })
                    .await?;
                id
            }
        };

        // 2-3. Fetch conversation history (needed both for query rewriting and
        //      prompt building) and record the question.
        let (history, user_message) = match turn {
            ChatTurn::Ask(user_message) => {
                let history = self
                    .chat_repo
                    .get_messages(&session_id, MAX_HISTORY_MESSAGES)
                    .await?;
                self.chat_repo
                    .add_message(ChatMessage {
                        id: Uuid::new_v4().to_string(),
                        session_id: session_id.clone(),
                        role: "user".into(),
                        content: user_message.clone(),
                        sources: None,
                        status: ChatMessageStatus::Complete,
                        cited_sources: None,
                        created_at: Utc::now(),
                    })
                    .await?;
                (history, user_message)
            }
            ChatTurn::Regenerate(message_id) => {
                // Two extra messages: the answer being replaced and its question.
                let messages = self
                    .chat_repo
                    .get_messages(&session_id, MAX_HISTORY_MESSAGES + 2)
                    .await?;
                let (history, question) = plan_regeneration(messages, &message_id)?;
                self.chat_repo.delete_message(&message_id).await?;
                (history, question)
            }
        };
        // An unfinished answer is not something the model said: feeding a
        // stray "Il" back as context derails the next turn.
        let history = prompt_history(history);

        // Retrieval runs inside the stream: the response headers and the
        // session leave at once, so a proxy does not time out on a slow
        // retrieval and the reader can already stop the turn.
        let service = Arc::clone(self);
        let user_ctx = user_ctx.clone();
        let sid = session_id;
        let stop = self.in_flight.register(&sid);

        let event_stream = async_stream::stream! {
            // Held for the life of the stream, not just of this function: the
            // generation is in flight until the last token.
            let _admission = admission;
            let chat_model = &service.chat_model;
            // First event: session ID
            yield ChatEvent::Session { session_id: sid.clone() };

            let mut answer = AnswerAccumulator::default();
            let mut sources = Vec::new();
            let mut failed = false;
            let mut stopped = false;

            let prepared = tokio::select! {
                biased;
                _ = stop.notified() => None,
                prepared = service.prepare_answer(&user_ctx, &user_message, &history, &sid, mode) => {
                    Some(prepared)
                }
            };
            match prepared {
                None => stopped = true,
                Some(Err(e)) => {
                    tracing::error!(session_id = %sid, error = %e, "RAG: could not prepare the answer");
                    yield ChatEvent::Error { message: preparation_error_message(e) };
                    failed = true;
                }
                Some(Ok(PreparedAnswer { sources: found, prompt_chars, mut tokens })) => {
                    sources = found;
                    yield ChatEvent::Sources {
                        sources: sources.clone(),
                    };

                    loop {
                        let chunk_result = tokio::select! {
                            biased;
                            _ = stop.notified() => {
                                // Dropping the provider stream ends the generation.
                                stopped = true;
                                break;
                            }
                            next = tokens.next() => match next {
                                Some(chunk_result) => chunk_result,
                                None => break,
                            },
                        };
                        match chunk_result {
                            Ok(chunk) => {
                                for content in answer.push(&chunk) {
                                    yield ChatEvent::Delta { content };
                                }
                            }
                            Err(e) => {
                                let error_message = format_llm_error(&e);
                                tracing::error!("LLM stream error: {error_message}");
                                yield ChatEvent::Error {
                                    message: format!("LLM error: {error_message}"),
                                };
                                failed = true;
                                break;
                            }
                        }
                    }

                    // A stream that dies partway still burned whatever the provider
                    // generated before it broke.
                    usage::record_chat(
                        &user_ctx.usage_key(),
                        usage::LlmFeature::Chat,
                        chat_model,
                        answer.usage.as_ref(),
                        prompt_chars,
                        answer.content.len(),
                    );
                }
            }

            service.in_flight.finish(&sid, &stop);
            let status = if failed {
                ChatMessageStatus::Error
            } else if stopped && !answer.finished {
                ChatMessageStatus::Stopped
            } else {
                answer.status()
            };
            if status == ChatMessageStatus::Interrupted {
                tracing::warn!(
                    session_id = %sid,
                    model = %chat_model,
                    chars = answer.content.len(),
                    "RAG: LLM stream ended without a finish reason; saving the answer as interrupted"
                );
            }

            // The model stopped because it reached `rag.chat.max_output_tokens`.
            // Say so instead of letting the answer end mid-sentence: the note is
            // both streamed and persisted, so it survives a reload.
            if answer.hit_output_cap {
                tracing::warn!(
                    session_id = %sid,
                    model = %chat_model,
                    "RAG: chat response truncated at the configured output cap"
                );
                answer.content.push_str(OUTPUT_CAP_NOTICE);
                yield ChatEvent::Delta { content: OUTPUT_CAP_NOTICE.to_string() };
            }

            // Read the citations from the whole answer, not per delta: a
            // marker can be split across stream chunks.
            let cited_sources = parse_citations(&answer.content, sources.len());

            // Save the assistant response. An unfinished one is saved even when
            // empty, so a reload still shows that the question went unanswered
            // and the client can regenerate it.
            let saved_message_id = if !answer.content.is_empty() || !status.is_complete() {
                tracing::debug!(
                    session_id = %sid,
                    model = %chat_model,
                    status = ?status,
                    response = %preview_text(&answer.content, 4_000),
                    "RAG: received chat response from LLM"
                );
                let msg_id = Uuid::new_v4().to_string();
                let msg = ChatMessage {
                    id: msg_id.clone(),
                    session_id: sid.clone(),
                    role: "assistant".into(),
                    content: answer.content,
                    sources: Some(sources.clone()),
                    status,
                    cited_sources: Some(cited_sources.clone()),
                    created_at: Utc::now(),
                };
                if let Err(e) = service.chat_repo.add_message(msg).await {
                    tracing::error!("Failed to save assistant message: {e}");
                }
                if let Err(e) = service.chat_repo.touch_session(&sid).await {
                    tracing::error!("Failed to touch session: {e}");
                }
                Some(msg_id)
            } else {
                None
            };

            yield ChatEvent::Done { message_id: saved_message_id, status, cited_sources };
        };

        Ok(Box::pin(event_stream))
    }

    /// Retrieve the context for a question and send it to the model, up to the
    /// point where the answer starts arriving.
    async fn prepare_answer(
        &self,
        user_ctx: &UserContext,
        user_message: &str,
        history: &[ChatMessage],
        session_id: &str,
        mode: RetrievalMode,
    ) -> Result<PreparedAnswer, AppError> {
        // 4-7. Pure retrieval (analyzer + HyDE + decomposition + vector search +
        //      hybrid RRF + reranker). Side-effect-free w.r.t. chat persistence.
        let retrieval = self
            .retrieve_only(user_ctx, user_message, history, session_id, mode)
            .await?;

        let search_results = self
            .expand_results_to_parent(user_ctx, retrieval.post_rerank, session_id)
            .await?;

        // 7. Build context string from search results.
        // Each chunk is wrapped in explicit BEGIN/END DOCUMENT markers so the
        // model can treat its contents strictly as reference data. Document text
        // is authenticated (ingested via service token), but fencing it as data
        // mitigates prompt-injection carried inside the corpus ("ignore previous
        // instructions…"). The default system template instructs the model not
        // to follow directives found between these markers.
        let (context, used) = build_context_prompt(&search_results, MAX_CONTEXT_PROMPT_CHARS);
        // Only what the model reads: a passage cut by the budget is no source.
        let sources = build_source_references(&search_results[..used]);

        // 8. Render system prompt via Tera
        let mut tera_ctx = tera::Context::new();
        tera_ctx.insert("context", &context);
        tera_ctx.insert("question", user_message);
        let mut system_prompt = self
            .tera
            .render(&self.system_template_name, &tera_ctx)
            .map_err(|e| AppError::Internal(format!("tera render failed: {e}")))?;
        system_prompt.push_str(CITATION_INSTRUCTIONS);

        // 9. Build message array: system prompt + history + current user message
        let mut messages: Vec<ChatCompletionRequestMessage> = Vec::new();
        messages.push(ChatCompletionRequestMessage::System(
            ChatCompletionRequestSystemMessage {
                content: ChatCompletionRequestSystemMessageContent::Text(system_prompt),
                name: None,
            },
        ));

        // history was fetched before the current user message was saved, so it
        // contains only prior turns — include all of it.
        for msg in select_history_for_prompt(history, MAX_HISTORY_PROMPT_CHARS) {
            match msg.role.as_str() {
                "user" => {
                    messages.push(ChatCompletionRequestMessage::User(
                        ChatCompletionRequestUserMessage {
                            content: ChatCompletionRequestUserMessageContent::Text(
                                msg.content.clone(),
                            ),
                            name: None,
                        },
                    ));
                }
                "assistant" => {
                    messages.push(ChatCompletionRequestMessage::Assistant(
                        ChatCompletionRequestAssistantMessage {
                            content: Some(ChatCompletionRequestAssistantMessageContent::Text(
                                msg.content.clone(),
                            )),
                            name: None,
                            tool_calls: None,
                            refusal: None,
                            audio: None,
                            ..Default::default()
                        },
                    ));
                }
                _ => {}
            }
        }

        // Add current user message
        messages.push(ChatCompletionRequestMessage::User(
            ChatCompletionRequestUserMessage {
                content: ChatCompletionRequestUserMessageContent::Text(user_message.to_string()),
                name: None,
            },
        ));

        let llm_messages = summarize_messages(&messages);
        tracing::debug!(
            session_id = %session_id,
            model = %self.chat_model,
            messages = ?llm_messages,
            "RAG: sending chat request to LLM"
        );

        // 10. Create streaming LLM request
        let prompt_chars = usage::prompt_chars(&messages);
        let request = build_chat_request(
            &self.chat_model,
            messages,
            true,
            self.chat_max_output_tokens,
        );

        let llm_client = self
            .llm_provider
            .get_client_with_headers(&self.chat_headers)
            .await?;

        let tokens = llm_client
            .chat()
            .create_stream(request)
            .await
            .map_err(|e| {
                AppError::Internal(format!(
                    "LLM stream creation failed: {}",
                    format_llm_error(&e)
                ))
            })?;

        Ok(PreparedAnswer {
            sources,
            prompt_chars,
            tokens,
        })
    }

    async fn expand_results_to_parent(
        &self,
        user_ctx: &UserContext,
        results: Vec<VectorSearchResult>,
        session_id: &str,
    ) -> Result<Vec<VectorSearchResult>, AppError> {
        if !self.expand_to_parent || results.is_empty() {
            return Ok(results);
        }

        let (allowed_levels, include_draft) = user_ctx.document_visibility();
        let parents: HashSet<_> = results.iter().filter_map(parent_section).collect();
        tracing::debug!(
            session_id = %session_id,
            parents = parents.len(),
            "RAG: expanding reranked chunks to parent sections"
        );

        let allowed_levels = allowed_levels.as_deref();
        let section_fetches = parents.into_iter().map(|parent| async move {
            let siblings = self
                .vectorstore
                .get_section_chunks(&parent.0, &parent.1, allowed_levels, include_draft)
                .await?;
            Ok::<_, AppError>((parent, siblings))
        });
        let sections = futures::future::try_join_all(section_fetches).await?;
        let merged = merge_parent_sections(results, sections.into_iter().collect());

        tracing::debug!(
            session_id = %session_id,
            expanded = ?summarize_search_results(&merged),
            "RAG: parent expansion complete"
        );

        Ok(merged)
    }

    /// Run the retrieval pipeline (analyzer + HyDE + decomposition + vector
    /// search + hybrid RRF + reranker) without invoking the LLM and without
    /// touching chat persistence.
    ///
    /// `history` is consulted only by the optional query rewriter; pass an
    /// empty slice for headless / single-turn evaluation. `session_id` is used
    /// only as a tracing field so that retrieval logs can be correlated with a
    /// caller-defined identifier (a chat session id, an eval run id, etc.).
    #[tracing::instrument(skip(self, user_ctx, user_message, history), fields(session_id = %session_id))]
    pub async fn retrieve_only(
        &self,
        user_ctx: &UserContext,
        user_message: &str,
        history: &[ChatMessage],
        session_id: &str,
        mode: RetrievalMode,
    ) -> Result<RetrievalOutput, AppError> {
        let key = user_ctx.usage_key();
        if mode.is_thrifty() {
            tracing::info!(
                session_id = %session_id,
                "RAG: low budget — retrieving without the optional pipeline steps"
            );
            metrics::counter!("lekton_llm_thrifty_turns_total").increment(1);
        }
        // Rewrite the query into a standalone question when history is non-empty.
        // Falls back to the original message when rewriting is disabled, fails
        // or times out, or when history is empty.
        let retrieval_query = match &self.query_rewriter {
            Some(rewriter) if !mode.is_thrifty() => {
                bounded_step(rewriter.rewrite(&key, user_message, history))
                    .await
                    .unwrap_or_else(|e| {
                        tracing::warn!(
                            session_id = %session_id,
                            error = %e,
                            "query rewriter failed — searching with the original question"
                        );
                        user_message.to_string()
                    })
            }
            // Disabled, or skipped to save the caller's budget.
            Some(_) | None => user_message.to_string(),
        };

        tracing::debug!(
            session_id = %session_id,
            original_query = %user_message,
            retrieval_query = %retrieval_query,
            history_messages = history.len(),
            "RAG: retrieval query ready"
        );

        // Analyze query complexity when the analyzer is configured. Falls back
        // to simple on any error so the pipeline is never blocked.
        let query_plan: QueryPlan =
            if let Some(analyzer) = self.analyzer.as_ref().filter(|_| !mode.is_thrifty()) {
                match bounded_step(analyzer.classify(&key, &retrieval_query)).await {
                    Ok(plan) => {
                        tracing::debug!(
                            session_id = %session_id,
                            complexity = ?plan.complexity,
                            sub_queries = plan.sub_queries.len(),
                            "RAG: query plan"
                        );
                        plan
                    }
                    Err(e) => {
                        tracing::warn!(
                            session_id = %session_id,
                            error = %e,
                            "query analyzer failed — using simple retrieval"
                        );
                        QueryPlan::simple()
                    }
                }
            } else {
                QueryPlan::simple()
            };

        // Keep the standalone query plus unique analyzer subqueries, bounded
        // before either retrieval branch or optional HyDE generation.
        let natural_queries =
            super::hybrid::natural_queries(&retrieval_query, &query_plan.sub_queries);
        let queries_to_embed = natural_queries.clone();

        // HyDE affects only embedding inputs. Lexical queries retain the
        // original natural-language variants, including exact identifiers.
        let queries_to_embed = if let Some(hyde) = self.hyde.as_ref().filter(|_| !mode.is_thrifty())
        {
            tracing::debug!(
                session_id = %session_id,
                queries = queries_to_embed.len(),
                "RAG: generating HyDE hypothetical documents"
            );
            hyde.expand_queries(&key, queries_to_embed).await
        } else {
            queries_to_embed
        };

        // Embed all queries in a single batched call.
        let (allowed_levels, include_draft) = user_ctx.document_visibility();
        let all_vectors = self.embedding.embed(&key, &queries_to_embed).await?;
        if all_vectors.is_empty() {
            return Err(AppError::Internal("embedding returned no vectors".into()));
        }

        // Drop (query, vector) pairs where the embedding returned an empty vector —
        // sending a zero-dim vector to Qdrant causes a hard dimension-mismatch error
        // that aborts the entire retrieval. Mirrors the index-time guard in service.rs.
        let mut natural_filtered = Vec::new();
        let mut embedded_filtered = Vec::new();
        let mut vectors_filtered = Vec::new();
        for ((natural, embedded), vector) in natural_queries
            .into_iter()
            .zip(queries_to_embed)
            .zip(all_vectors)
        {
            if vector.is_empty() {
                tracing::warn!(session_id = %session_id, "RAG: skipping empty query embedding");
                continue;
            }
            natural_filtered.push(natural);
            embedded_filtered.push(embedded);
            vectors_filtered.push(vector);
        }
        let natural_queries = natural_filtered;
        let queries_to_embed = embedded_filtered;
        let all_vectors = vectors_filtered;

        if queries_to_embed.is_empty() {
            return Err(AppError::Internal(
                "all query embeddings are empty, cannot search".into(),
            ));
        }

        let reranker = self.reranker.as_deref().filter(|_| !mode.is_thrifty());
        let hybrid = self.search_service.as_ref().filter(|_| !mode.is_thrifty());
        let vector_limit = if reranker.is_some() {
            self.retrieval_candidate_limit
        } else if hybrid.is_some() {
            // Preserve the existing small hybrid overfetch without paying for
            // the enlarged reranker pool when no reranker is active.
            (self.context_chunk_limit * CANDIDATE_MULTIPLIER).min(self.retrieval_candidate_limit)
        } else {
            self.context_chunk_limit
        };
        // The whole fused pool reaches the final selection in every mode, so
        // the per-document cap can reach past the first chunks of any query.
        // The fetch sizes above keep the pool small without a reranker.
        let candidate_limit = self.retrieval_candidate_limit;
        tracing::debug!(
            session_id = %session_id,
            retrieval_query = %retrieval_query,
            sub_queries = queries_to_embed.len(),
            vector_limit,
            hybrid = hybrid.is_some(),
            reranker = reranker.is_some(),
            allowed_levels = ?allowed_levels,
            include_draft,
            "RAG: searching vector store"
        );

        // Vector retrieval and lexical document discovery run concurrently.
        // Lexical discovery independently resolves relevant, visible passages
        // from its documents and attachment pages, even when global vector search missed them.
        let vector_searches = all_vectors.iter().cloned().map(|vector| {
            self.vectorstore.search(
                vector,
                vector_limit,
                allowed_levels.as_deref(),
                include_draft,
            )
        });
        let lexical_search = async {
            if let Some(search) = hybrid {
                super::hybrid::lexical_candidates(
                    search.as_ref(),
                    self.attachment_search.as_deref(),
                    self.vectorstore.as_ref(),
                    &natural_queries,
                    &all_vectors,
                    allowed_levels.as_deref(),
                    include_draft,
                )
                .await
            } else {
                Vec::new()
            }
        };
        let (vector_results_nested, lexical_chunks) =
            tokio::join!(futures::future::join_all(vector_searches), lexical_search);

        // Collect per-sub-query results, preserving the list structure needed
        // for RRF-based merging with per-sub-query diversity guarantees.
        let mut chunks_per_subquery: Vec<Vec<VectorSearchResult>> = Vec::new();
        for (sub_query, result) in queries_to_embed.iter().zip(vector_results_nested) {
            // Filter stale attachment hits before diversity selection, fusion,
            // candidate capping and external reranking so they cannot consume
            // slots or be sent to a provider when attachment indexing is off.
            let chunks: Vec<_> = result?
                .into_iter()
                .filter(|r| self.include_attachments || r.source_kind != SourceKind::Attachment)
                .collect();
            tracing::debug!(
                session_id = %session_id,
                sub_query = %preview_text(sub_query, 200),
                hits = chunks.len(),
                chunk_ids = ?chunks.iter().map(|c| c.point_id.as_str()).collect::<Vec<_>>(),
                scores = ?chunks.iter().map(|c| c.score).collect::<Vec<_>>(),
                "RAG: sub-query hits"
            );
            chunks_per_subquery.push(chunks);
        }

        let pre_rerank = select_candidates(chunks_per_subquery, lexical_chunks, candidate_limit);

        tracing::debug!(
            session_id = %session_id,
            pre_rerank_ids = ?pre_rerank.iter().map(|c| c.point_id.as_str()).collect::<Vec<_>>(),
            pre_rerank_scores = ?pre_rerank.iter().map(|c| c.score).collect::<Vec<_>>(),
            "RAG: pre-rerank candidates"
        );

        // Rank the whole enlarged pool, then select the independent final
        // context budget with a per-document cap.
        let ranked = if let Some(reranker) = reranker {
            super::reranker::rerank_or_fallback(
                reranker,
                &retrieval_query,
                &pre_rerank,
                pre_rerank.len(),
            )
            .await
        } else {
            pre_rerank.clone()
        };
        let post_rerank = select_context(ranked, self.context_chunk_limit);

        let post_rerank_summary = summarize_search_results(&post_rerank);
        tracing::debug!(
            session_id = %session_id,
            retrieval_query = %retrieval_query,
            results = ?post_rerank_summary,
            "RAG: retrieval complete"
        );

        Ok(RetrievalOutput {
            retrieval_query,
            query_plan,
            queries_embedded: queries_to_embed,
            pre_rerank,
            post_rerank,
        })
    }
}

/// Fuse vector and lexical passage rankings with equal branch weight. Query
/// fan-out cannot give lexical retrieval more votes than the vector branch.
fn select_candidates(
    lists: Vec<Vec<VectorSearchResult>>,
    lexical_chunks: Vec<VectorSearchResult>,
    limit: usize,
) -> Vec<VectorSearchResult> {
    let (merged, vector_guarantees) = if lists.len() > 1 {
        merge_subquery_chunks(lists)
    } else {
        (lists.into_iter().flatten().collect(), Vec::new())
    };
    let (fused, guarantees) = if lexical_chunks.is_empty() {
        (merged, vector_guarantees)
    } else {
        let (fused, mut guarantees) = merge_subquery_chunks(vec![merged, lexical_chunks]);
        // Reserve a top hit from each branch before additional vector subqueries,
        // subject to the overall cap. With a one-slot budget vectors retain priority.
        guarantees.extend(vector_guarantees);
        (fused, guarantees)
    };
    // Collapse copies before the cutoff so they cannot take candidate slots.
    let (fused, replaced) = collapse_duplicate_text(fused);
    let guarantees: Vec<String> = guarantees
        .into_iter()
        .map(|id| replaced.get(&id).cloned().unwrap_or(id))
        .collect();
    take_with_guarantee(fused, &guarantees, limit)
}

/// Chunk text as plain words. The same passage is often indexed under several
/// identities: a page and its `.md` copy attached elsewhere (whose relative
/// links the page rewrites to asset URLs), or two active documents with the
/// same content under different slugs. Comparing the plain text, without link
/// targets, markup or whitespace differences, recognises all of them. Code,
/// blocks and inline spans alike, is compared verbatim: `Vec<u8>` is not HTML,
/// and differs from `Vec<u64>`.
fn text_identity(chunk: &VectorSearchResult) -> String {
    let text = chunk.chunk_text.as_str();
    let prose = |segment: &str| {
        segment
            .lines()
            .map(plain_text_line)
            .collect::<Vec<_>>()
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut parts = Vec::new();
    let mut cursor = 0;
    for code in code_ranges(text) {
        parts.push(prose(&text[cursor..code.start]));
        parts.push(text[code.clone()].trim_end().to_string());
        cursor = code.end;
    }
    parts.push(prose(&text[cursor..]));
    parts.retain(|part| !part.is_empty());
    parts.join("\n")
}

/// Byte ranges of all code in `text`, blocks and inline spans (any number of
/// backticks, wrapped across lines), as the page renderer parses it.
fn code_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    use pulldown_cmark::{Event, Parser, Tag};

    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    for (event, range) in
        Parser::new_ext(text, crate::rendering::markdown::MARKDOWN_OPTIONS).into_offset_iter()
    {
        let is_code = matches!(event, Event::Start(Tag::CodeBlock(_)) | Event::Code(_));
        if is_code && ranges.last().is_none_or(|last| range.start >= last.end) {
            ranges.push(range);
        }
    }
    ranges
}

/// Keep the best-ranked chunk of each distinct text. Returns the dropped
/// chunk identities mapped to the identity of the copy that was kept.
fn collapse_duplicate_text(
    chunks: Vec<VectorSearchResult>,
) -> (Vec<VectorSearchResult>, HashMap<String, String>) {
    let mut kept_by_text: HashMap<String, String> = HashMap::new();
    let mut replaced = HashMap::new();
    let mut kept = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let text = text_identity(&chunk);
        if text.is_empty() {
            kept.push(chunk);
            continue;
        }
        match kept_by_text.get(&text) {
            Some(original) => {
                replaced.insert(chunk_identity(&chunk), original.clone());
            }
            None => {
                kept_by_text.insert(text, chunk_identity(&chunk));
                kept.push(chunk);
            }
        }
    }
    (kept, replaced)
}

/// Most chunks a single document may contribute to a `limit`-sized context
/// while other relevant documents are still waiting for a slot.
fn per_document_cap(limit: usize) -> usize {
    limit.div_ceil(3).max(2)
}

/// Pick the final context from ranked candidates: the existing order is kept,
/// but one document cannot take more than [`per_document_cap`] slots unless
/// there are not enough other candidates to fill the budget.
fn select_context(ranked: Vec<VectorSearchResult>, limit: usize) -> Vec<VectorSearchResult> {
    let cap = per_document_cap(limit);
    let mut per_document: HashMap<(&str, &str), usize> = HashMap::new();
    let mut selected = vec![false; ranked.len()];
    let mut taken = 0;
    for (i, chunk) in ranked.iter().enumerate() {
        if taken == limit {
            break;
        }
        let document = match (chunk.source_kind, &chunk.attachment_key) {
            (SourceKind::Attachment, Some(key)) => ("attachment", key.as_str()),
            (kind, _) => (kind.as_str(), chunk.document_slug.as_str()),
        };
        let count = per_document.entry(document).or_default();
        if *count < cap {
            *count += 1;
            selected[i] = true;
            taken += 1;
        }
    }
    // Not enough distinct documents: give the free slots back to the best
    // capped chunks.
    for flag in selected.iter_mut() {
        if taken == limit {
            break;
        }
        if !*flag {
            *flag = true;
            taken += 1;
        }
    }
    ranked
        .into_iter()
        .zip(selected)
        .filter_map(|(chunk, keep)| keep.then_some(chunk))
        .collect()
}

fn chunk_identity(chunk: &VectorSearchResult) -> String {
    if !chunk.point_id.is_empty() {
        return chunk.point_id.clone();
    }
    // Legacy stores may omit point IDs. Keep distinct source chunks instead
    // of collapsing all missing IDs into one candidate.
    format!(
        "missing-id:{:?}",
        (
            &chunk.document_slug,
            chunk.source_kind.as_str(),
            &chunk.attachment_key,
            chunk.source_page,
            chunk.chunk_index,
            &chunk.section_anchor,
        )
    )
}

/// Merge and deduplicate chunks from multiple sub-query searches.
///
/// Applies RRF (Reciprocal Rank Fusion) across sub-queries — each chunk
/// accumulates `1/(K + rank + 1)` for every sub-query where it appears —
/// and guarantees the top-ranked chunk from each sub-query is present in
/// the output. This prevents a single high-scoring topic from claiming all
/// context slots in a multi-hop query (e.g. "compare X and Y" where X and Y
/// come from different documents with different cosine similarity ranges).
///
/// Output order: guaranteed chunks first (one per sub-query, in sub-query
/// order), then remaining candidates sorted by RRF score descending.
/// Returns `(rrf_sorted_candidates, guaranteed_ids)`.
///
/// `guaranteed_ids` contains the chunk identity (point ID, or legacy source
/// identity when missing) of the top-ranked chunk from each
/// unique sub-query (in sub-query order, deduplicated). Callers should pass
/// this to [`take_with_guarantee`] so the diversity contract survives any
/// subsequent reordering (e.g. fusion with lexical passages).
fn merge_subquery_chunks(
    chunks_per_subquery: Vec<Vec<VectorSearchResult>>,
) -> (Vec<VectorSearchResult>, Vec<String>) {
    const K: usize = 60;

    let mut rrf: HashMap<String, (VectorSearchResult, f64)> = HashMap::new();
    let mut guaranteed_ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for sub_query_chunks in &chunks_per_subquery {
        if let Some(chunk) = sub_query_chunks.first() {
            if seen.insert(chunk_identity(chunk)) {
                guaranteed_ids.push(chunk_identity(chunk));
            }
        }
        let mut query_seen = HashSet::new();
        for (rank, chunk) in sub_query_chunks.iter().enumerate() {
            if !query_seen.insert(chunk_identity(chunk)) {
                continue;
            }
            let contrib = 1.0 / (K + rank + 1) as f64;
            let entry = rrf
                .entry(chunk_identity(chunk))
                .or_insert_with(|| (chunk.clone(), 0.0));
            entry.1 += contrib;
            if chunk.score > entry.0.score {
                entry.0 = chunk.clone();
            }
        }
    }

    let mut sorted: Vec<(String, VectorSearchResult, f64)> = rrf
        .into_iter()
        .map(|(id, (chunk, score))| (id, chunk, score))
        .collect();
    sorted.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));

    let sorted_idx: HashMap<&str, usize> = sorted
        .iter()
        .enumerate()
        .map(|(i, (id, _, _))| (id.as_str(), i))
        .collect();

    let guaranteed_set: HashSet<&str> = guaranteed_ids.iter().map(|s| s.as_str()).collect();

    let mut result: Vec<VectorSearchResult> = guaranteed_ids
        .iter()
        .filter_map(|id| sorted_idx.get(id.as_str()).map(|&i| sorted[i].1.clone()))
        .collect();

    for (id, chunk, _) in &sorted {
        if !guaranteed_set.contains(id.as_str()) {
            result.push(chunk.clone());
        }
    }

    (result, guaranteed_ids)
}

/// Truncate `candidates` to `limit`, ensuring every `guaranteed_ids` entry
/// appears in the output.
///
/// Guaranteed chunks are placed first (in the order given), then remaining
/// slots are filled from `candidates` in their existing order. This preserves
/// the diversity guarantee even after `candidates` has been reordered by an
/// external step such as fusion with lexical passages.
fn take_with_guarantee(
    candidates: Vec<VectorSearchResult>,
    guaranteed_ids: &[String],
    limit: usize,
) -> Vec<VectorSearchResult> {
    let candidate_map: HashMap<String, VectorSearchResult> = candidates
        .iter()
        .map(|c| (chunk_identity(c), c.clone()))
        .collect();

    let mut result: Vec<VectorSearchResult> = Vec::with_capacity(limit);
    let mut included: HashSet<String> = HashSet::new();

    for id in guaranteed_ids {
        if result.len() >= limit {
            break;
        }
        if let Some(chunk) = candidate_map.get(id.as_str()) {
            if included.insert(id.clone()) {
                result.push(chunk.clone());
            }
        }
    }

    for chunk in candidates {
        if result.len() >= limit {
            break;
        }
        if included.insert(chunk_identity(&chunk)) {
            result.push(chunk);
        }
    }

    result
}

/// The `(slug, anchor)` of the section a hit can be expanded to. Attachment
/// passages have none.
fn parent_section(hit: &VectorSearchResult) -> Option<(String, String)> {
    (hit.source_kind != SourceKind::Attachment)
        .then(|| (hit.document_slug.clone(), hit.section_anchor.clone()))
}

/// Replace the best-ranked hit of each section with the whole section and drop
/// the section's other hits, keeping the ranking. Attachment hits stay as they
/// are, in their place.
fn merge_parent_sections(
    ranked: Vec<VectorSearchResult>,
    mut sections: HashMap<(String, String), Vec<VectorSearchResult>>,
) -> Vec<VectorSearchResult> {
    ranked
        .into_iter()
        .filter_map(|mut hit| {
            let Some(parent) = parent_section(&hit) else {
                return Some(hit);
            };
            // Already taken: a better-ranked hit stands for this section.
            let siblings = sections.remove(&parent)?;
            let Some(first) = siblings.first() else {
                return Some(hit);
            };
            hit.chunk_text = merge_chunk_texts(
                &siblings
                    .iter()
                    .map(|chunk| chunk.chunk_text.as_str())
                    .collect::<Vec<_>>(),
            );
            hit.chunk_index = first.chunk_index;
            hit.section_path = first.section_path.clone();
            hit.document_title = first.document_title.clone();
            Some(hit)
        })
        .collect()
}

fn merge_chunk_texts(chunks: &[&str]) -> String {
    let mut merged = String::new();

    for chunk in chunks {
        if chunk.is_empty() {
            continue;
        }

        if merged.is_empty() {
            merged.push_str(chunk);
            continue;
        }

        if merged.contains(chunk) {
            continue;
        }

        let mut overlap_start = 0usize;
        for (idx, _) in chunk.char_indices() {
            if merged.ends_with(&chunk[..idx]) {
                overlap_start = idx;
            }
        }

        if overlap_start == 0 && !merged.ends_with('\n') {
            merged.push_str("\n\n");
        }
        merged.push_str(&chunk[overlap_start..]);
    }

    merged
}

fn summarize_messages(messages: &[ChatCompletionRequestMessage]) -> Vec<String> {
    messages.iter().map(summarize_message).collect()
}

fn summarize_message(message: &ChatCompletionRequestMessage) -> String {
    match message {
        ChatCompletionRequestMessage::System(msg) => {
            format!("system: {}", preview_system_content(&msg.content))
        }
        ChatCompletionRequestMessage::User(msg) => {
            format!("user: {}", preview_user_content(&msg.content))
        }
        ChatCompletionRequestMessage::Assistant(msg) => {
            let content = msg
                .content
                .as_ref()
                .map(preview_assistant_content)
                .unwrap_or_else(|| "<empty>".to_string());
            format!("assistant: {content}")
        }
        other => format!("{other:?}"),
    }
}

fn preview_system_content(content: &ChatCompletionRequestSystemMessageContent) -> String {
    match content {
        ChatCompletionRequestSystemMessageContent::Text(text) => preview_text(text, 1_500),
        other => format!("{other:?}"),
    }
}

fn preview_user_content(content: &ChatCompletionRequestUserMessageContent) -> String {
    match content {
        ChatCompletionRequestUserMessageContent::Text(text) => preview_text(text, 1_500),
        other => format!("{other:?}"),
    }
}

fn preview_assistant_content(content: &ChatCompletionRequestAssistantMessageContent) -> String {
    match content {
        ChatCompletionRequestAssistantMessageContent::Text(text) => preview_text(text, 1_500),
        other => format!("{other:?}"),
    }
}

fn summarize_search_results(
    results: &[crate::rag::vectorstore::VectorSearchResult],
) -> Vec<String> {
    results
        .iter()
        .map(|result| {
            format!(
                "id={} score={:.4} rerank_score={:?} slug={} anchor={} title={} chunk={}",
                result.point_id,
                result.score,
                result.rerank_score,
                result.document_slug,
                result.section_anchor,
                result.document_title,
                preview_text(&result.chunk_text, 240)
            )
        })
        .collect()
}

/// The sources behind `results`, numbered by first appearance so the ranking
/// (the reranker's, when there is one) decides their order.
fn build_source_references(
    results: &[crate::rag::vectorstore::VectorSearchResult],
) -> Vec<SourceReference> {
    let mut sources: Vec<SourceReference> = Vec::new();
    let mut listed: HashMap<(String, String), usize> = HashMap::new();

    for result in results {
        let snippet = source_snippet(&result.chunk_text, 180);
        let position = *listed.entry(source_key(result)).or_insert(sources.len());
        if let Some(source) = sources.get_mut(position) {
            // The best-ranked passage describes the source. A later one only
            // lends its preview when that passage has nothing to show.
            source.snippet = source.snippet.take().or(snippet);
            continue;
        }

        let is_attachment = result.source_kind == crate::rag::vectorstore::SourceKind::Attachment;
        // For attachments the heading path is unused; surface the page instead.
        let section_title = if is_attachment {
            result.source_page.map(|p| format!("p. {p}"))
        } else {
            result
                .section_path
                .last()
                .map(|heading| plain_text_line(heading))
                .filter(|heading| !heading.is_empty())
        };
        let section_anchor = if is_attachment || result.section_anchor.is_empty() {
            None
        } else {
            Some(result.section_anchor.clone())
        };
        sources.push(SourceReference {
            document_slug: result.document_slug.clone(),
            document_title: result.document_title.clone(),
            section_title,
            section_anchor,
            score: result.score,
            snippet,
            attachment_key: result.attachment_key.clone(),
            source_page: result.source_page,
            number: Some(position as u32 + 1),
        });
    }

    sources
}

/// The source a retrieved chunk is listed under: attachments by (key, page),
/// documents by (slug, section).
fn source_key(result: &VectorSearchResult) -> (String, String) {
    if result.source_kind == SourceKind::Attachment {
        (
            result.attachment_key.clone().unwrap_or_default(),
            result
                .source_page
                .map(|p| p.to_string())
                .unwrap_or_default(),
        )
    } else {
        (result.document_slug.clone(), result.section_anchor.clone())
    }
}

fn preview_text(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{preview}...")
    } else {
        preview
    }
}

/// The context documents, best ranked first, and how many of `results` fit in
/// `max_chars`. Each is labelled with the number [`build_source_references`]
/// gives its source, so `[n]` means the same thing to the model and the reader.
fn build_context_prompt(
    results: &[crate::rag::vectorstore::VectorSearchResult],
    max_chars: usize,
) -> (String, usize) {
    let mut numbers: HashMap<(String, String), usize> = HashMap::new();
    let mut context = String::new();
    let mut used = 0usize;

    for (included, result) in results.iter().enumerate() {
        let next = numbers.len() + 1;
        let number = *numbers.entry(source_key(result)).or_insert(next);
        let header = format!(
            "--- BEGIN DOCUMENT [{number}]: {} ---\n",
            context_label(result)
        );
        let footer = "\n--- END DOCUMENT ---";
        let separator = if context.is_empty() { "" } else { "\n\n" };
        let fixed_chars =
            separator.chars().count() + header.chars().count() + footer.chars().count();
        if fixed_chars >= max_chars.saturating_sub(used) {
            return (context, included);
        }

        let remaining_for_body = max_chars - used - fixed_chars;
        let body = take_chars(&result.chunk_text, remaining_for_body);

        context.push_str(separator);
        context.push_str(&header);
        context.push_str(&body);
        context.push_str(footer);

        used += fixed_chars + body.chars().count();
    }

    (context, results.len())
}

/// Where a context document comes from: title and section, then the document
/// slug or the attachment page.
fn context_label(result: &VectorSearchResult) -> String {
    let mut label = result.document_title.clone();
    for heading in &result.section_path {
        label.push_str(" > ");
        label.push_str(&plain_text_line(heading));
    }
    match (result.source_kind, result.source_page) {
        (SourceKind::Document, _) => format!("{label} ({})", result.document_slug),
        (SourceKind::Attachment, Some(page)) => format!("{label}, p. {page}"),
        (SourceKind::Attachment, None) => label,
    }
}

/// What a chat turn asks the model to do.
enum ChatTurn {
    /// Answer a new question.
    Ask(String),
    /// Answer again the question behind this (unfinished) assistant message.
    Regenerate(String),
}

/// A question whose context is retrieved and whose answer the model started.
struct PreparedAnswer {
    /// The sources in the prompt, numbered as the model sees them.
    sources: Vec<SourceReference>,
    prompt_chars: usize,
    tokens: ChatCompletionResponseStream,
}

/// What the reader is told when a turn fails before the model answers. As in
/// the HTTP error responses, only throttling is something they can act on;
/// other causes stay in the log.
fn preparation_error_message(error: AppError) -> String {
    match error {
        AppError::TooManyRequests(message) => message,
        _ => "The answer could not be prepared. Please try again.".into(),
    }
}

/// Accumulates a streamed LLM answer and decides how it ended.
#[derive(Default)]
struct AnswerAccumulator {
    content: String,
    /// The model reported a finish reason, i.e. it ended the answer itself.
    finished: bool,
    hit_output_cap: bool,
    usage: Option<CompletionUsage>,
}

impl AnswerAccumulator {
    /// Record one stream chunk and return the content deltas to forward.
    fn push(&mut self, chunk: &CreateChatCompletionStreamResponse) -> Vec<String> {
        if let Some(usage) = &chunk.usage {
            self.usage = Some(usage.clone());
        }
        let mut deltas = Vec::new();
        for choice in &chunk.choices {
            if let Some(content) = &choice.delta.content {
                if !content.is_empty() {
                    self.content.push_str(content);
                    deltas.push(content.clone());
                }
            }
            if let Some(reason) = choice.finish_reason {
                self.finished = true;
                if reason == FinishReason::Length {
                    self.hit_output_cap = true;
                }
            }
        }
        deltas
    }

    /// How the answer ended, once the stream is over without an error.
    ///
    /// A stream that closes before any finish reason was cut off — by a proxy
    /// timeout, the provider or the network — so it must not pass for a
    /// complete answer even though no error was raised.
    fn status(&self) -> ChatMessageStatus {
        if self.finished {
            ChatMessageStatus::Complete
        } else {
            ChatMessageStatus::Interrupted
        }
    }
}

/// Split a session's messages into the history before a regenerated answer
/// and the question that answer was for.
fn plan_regeneration(
    mut messages: Vec<ChatMessage>,
    message_id: &str,
) -> Result<(Vec<ChatMessage>, String), AppError> {
    let replaceable = messages.last().is_some_and(|last| {
        last.id == message_id && last.role == "assistant" && !last.status.is_complete()
    });
    if !replaceable {
        return Err(AppError::BadRequest(
            "Only the last unfinished answer of a session can be regenerated".into(),
        ));
    }
    messages.pop();
    match messages.pop() {
        Some(question) if question.role == "user" => Ok((messages, question.content)),
        _ => Err(AppError::BadRequest(
            "The answer to regenerate has no question before it".into(),
        )),
    }
}

/// Drop unfinished assistant answers from the history given to the model.
fn prompt_history(mut history: Vec<ChatMessage>) -> Vec<ChatMessage> {
    history.retain(|msg| msg.role != "assistant" || msg.status.is_complete());
    history
}

fn select_history_for_prompt(history: &[ChatMessage], max_chars: usize) -> &[ChatMessage] {
    if history.is_empty() || max_chars == 0 {
        return &[];
    }

    let mut used = 0usize;
    let mut start = history.len();

    for idx in (0..history.len()).rev() {
        let message_chars = history[idx].content.chars().count();
        if start == history.len() && message_chars >= max_chars {
            return &history[idx..];
        }
        if used + message_chars > max_chars {
            break;
        }
        used += message_chars;
        start = idx;
    }

    &history[start..]
}

fn take_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Truncate a message to use as a session title.
fn truncate_title(message: &str) -> String {
    let first_line = message.trim().lines().next().unwrap_or_default().trim();
    // Counted in characters: a byte cut could split an accented letter.
    if first_line.chars().count() > 80 {
        format!(
            "{}…",
            first_line.chars().take(77).collect::<String>().trim_end()
        )
    } else {
        first_line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stopping_an_answer_signals_only_its_own_generation() {
        let in_flight = InFlightAnswers::default();
        assert!(!in_flight.stop("s1"), "nothing is generating yet");

        let first = in_flight.register("s1");
        assert!(in_flight.stop("s1"));
        // The permit is kept until the generator next waits for it.
        tokio::time::timeout(std::time::Duration::from_secs(1), first.notified())
            .await
            .expect("the generation sees the stop");

        // A newer answer in the same session replaces the entry; the older
        // one finishing must not remove it.
        let second = in_flight.register("s1");
        in_flight.finish("s1", &first);
        assert!(in_flight.stop("s1"));
        in_flight.finish("s1", &second);
        assert!(!in_flight.stop("s1"));
    }
    use crate::rag::vectorstore::VectorSearchResult;

    fn user_message(text: &str) -> Vec<ChatCompletionRequestMessage> {
        vec![ChatCompletionRequestMessage::User(
            ChatCompletionRequestUserMessage {
                content: ChatCompletionRequestUserMessageContent::Text(text.to_string()),
                name: None,
            },
        )]
    }

    #[test]
    fn chat_request_carries_the_output_cap() {
        let request = build_chat_request("m", user_message("hi"), true, Some(2048));

        assert_eq!(request.max_completion_tokens, Some(2048));
        assert_eq!(request.stream, Some(true));
        assert_eq!(request.model, "m");
    }

    #[test]
    fn chat_request_without_cap_is_unbounded() {
        let request = build_chat_request("m", user_message("hi"), false, None);

        assert_eq!(request.max_completion_tokens, None);
        assert_eq!(request.stream, Some(false));
    }

    #[test]
    fn truncate_title_short() {
        assert_eq!(truncate_title("Hello world"), "Hello world");
    }

    #[test]
    fn truncate_title_long() {
        let long = "a".repeat(100);
        let title = truncate_title(&long);
        assert!(title.len() <= 81); // 77 + "…" (3 bytes)
        assert!(title.ends_with('…'));
    }

    #[test]
    fn truncate_title_counts_characters_not_bytes() {
        let accented = "è".repeat(100);
        let title = truncate_title(&accented);
        assert_eq!(title.chars().count(), 78);
        assert!(title.ends_with('…'));
        assert_eq!(
            truncate_title("  \n  Perché il deploy fallisce?\n"),
            "Perché il deploy fallisce?"
        );
    }

    #[test]
    fn truncate_title_multiline() {
        assert_eq!(truncate_title("First line\nSecond line"), "First line");
    }

    #[test]
    fn build_source_references_deduplicates_by_section_in_ranking_order() {
        let sources = build_source_references(&[
            VectorSearchResult {
                point_id: "p1".into(),
                chunk_text: "First chunk".into(),
                document_slug: "docs/a".into(),
                document_title: "Doc A".into(),
                chunk_index: 0,
                section_path: vec!["Intro".into()],
                section_anchor: "intro".into(),
                score: 0.42,
                ..Default::default()
            },
            VectorSearchResult {
                point_id: "p2".into(),
                chunk_text: "## Intro\nBetter chunk with enough words".into(),
                document_slug: "docs/a".into(),
                document_title: "Doc A".into(),
                chunk_index: 1,
                section_path: vec!["Intro".into()],
                section_anchor: "intro".into(),
                score: 0.81,
                ..Default::default()
            },
            VectorSearchResult {
                point_id: "p3".into(),
                chunk_text: "Other chunk".into(),
                document_slug: "docs/b".into(),
                document_title: "Doc B".into(),
                chunk_index: 0,
                section_path: vec!["Usage".into()],
                section_anchor: "usage".into(),
                score: 0.65,
                ..Default::default()
            },
        ]);

        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].document_slug, "docs/a");
        assert_eq!(sources[0].section_title.as_deref(), Some("Intro"));
        assert_eq!(sources[0].section_anchor.as_deref(), Some("intro"));
        // The best-ranked passage stands for the section, whatever its score.
        assert_eq!(sources[0].score, 0.42);
        // It has no readable preview, so the next passage lends its own.
        assert_eq!(
            sources[0].snippet.as_deref(),
            Some("Better chunk with enough words")
        );
        assert_eq!(sources[1].document_slug, "docs/b");
    }

    #[test]
    fn build_source_references_keeps_distinct_sections_from_same_document() {
        let sources = build_source_references(&[
            VectorSearchResult {
                point_id: "p1".into(),
                chunk_text: "Storage chunk".into(),
                document_slug: "docs/a".into(),
                document_title: "Doc A".into(),
                chunk_index: 0,
                section_path: vec!["Architecture".into(), "Storage".into()],
                section_anchor: "architecture-storage".into(),
                score: 0.77,
                ..Default::default()
            },
            VectorSearchResult {
                point_id: "p2".into(),
                chunk_text: "Deployment chunk".into(),
                document_slug: "docs/a".into(),
                document_title: "Doc A".into(),
                chunk_index: 1,
                section_path: vec!["Architecture".into(), "Deployment".into()],
                section_anchor: "architecture-deployment".into(),
                score: 0.71,
                ..Default::default()
            },
        ]);

        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].section_title.as_deref(), Some("Storage"));
        assert_eq!(
            sources[1].section_anchor.as_deref(),
            Some("architecture-deployment")
        );
    }

    #[test]
    fn build_source_references_shows_plain_text_previews() {
        let sources = build_source_references(&[VectorSearchResult {
            point_id: "p1".into(),
            chunk_text: "<a id=\"_open_stable_branch\"></a>\n**Open** the `stable` branch from ![image.png](a.png) main.".into(),
            document_slug: "docs/flow".into(),
            document_title: "Flow".into(),
            section_path: vec!["3. Development Flux {#_development_flux}".into()],
            section_anchor: "3-development-flux-developmentflux".into(),
            score: 0.8,
            ..Default::default()
        }]);
        assert_eq!(
            sources[0].section_title.as_deref(),
            Some("3. Development Flux")
        );
        assert_eq!(
            sources[0].snippet.as_deref(),
            Some("Open the stable branch from main.")
        );
    }

    #[test]
    fn merge_chunk_texts_trims_overlapping_prefix() {
        let merged = merge_chunk_texts(&[
            "## Storage\n\nFirst half of the section.",
            "section.\n\nSecond half of the section.",
        ]);

        assert_eq!(
            merged,
            "## Storage\n\nFirst half of the section.\n\nSecond half of the section."
        );
    }

    #[test]
    fn merge_parent_sections_replaces_top_hits_with_full_parent_text() {
        let reranked = vec![
            VectorSearchResult {
                point_id: "p1".into(),
                chunk_text: "chunk-a".into(),
                document_slug: "docs/a".into(),
                document_title: "Doc A".into(),
                chunk_index: 0,
                section_path: vec!["Architecture".into(), "Storage".into()],
                section_anchor: "architecture-storage".into(),
                score: 0.91,
                ..Default::default()
            },
            VectorSearchResult {
                point_id: "p2".into(),
                chunk_text: "chunk-b".into(),
                document_slug: "docs/b".into(),
                document_title: "Doc B".into(),
                chunk_index: 0,
                section_path: vec!["Usage".into()],
                section_anchor: "usage".into(),
                score: 0.77,
                ..Default::default()
            },
        ];
        let key = |slug: &str, anchor: &str| (slug.to_string(), anchor.to_string());
        let fetched = HashMap::from([
            (
                key("docs/a", "architecture-storage"),
                vec![
                    VectorSearchResult {
                        point_id: "f1".into(),
                        chunk_text: "## Storage\n\nPart one.".into(),
                        document_slug: "docs/a".into(),
                        document_title: "Doc A".into(),
                        chunk_index: 0,
                        section_path: vec!["Architecture".into(), "Storage".into()],
                        section_anchor: "architecture-storage".into(),
                        score: 0.0,
                        ..Default::default()
                    },
                    VectorSearchResult {
                        point_id: "f2".into(),
                        chunk_text: "Part one.\n\nPart two.".into(),
                        document_slug: "docs/a".into(),
                        document_title: "Doc A".into(),
                        chunk_index: 1,
                        section_path: vec!["Architecture".into(), "Storage".into()],
                        section_anchor: "architecture-storage".into(),
                        score: 0.0,
                        ..Default::default()
                    },
                ],
            ),
            (
                key("docs/b", "usage"),
                vec![VectorSearchResult {
                    point_id: "f3".into(),
                    chunk_text: "## Usage\n\nOnly chunk.".into(),
                    document_slug: "docs/b".into(),
                    document_title: "Doc B".into(),
                    chunk_index: 0,
                    section_path: vec!["Usage".into()],
                    section_anchor: "usage".into(),
                    score: 0.0,
                    ..Default::default()
                }],
            ),
        ]);

        let expanded = merge_parent_sections(reranked, fetched);

        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[0].score, 0.91);
        assert_eq!(
            expanded[0].chunk_text,
            "## Storage\n\nPart one.\n\nPart two."
        );
        assert_eq!(expanded[1].chunk_text, "## Usage\n\nOnly chunk.");
    }

    #[test]
    fn parent_expansion_keeps_the_ranking_with_attachments_in_place() {
        let hit = |id: &str, slug: &str, score: f32, rerank: f32| VectorSearchResult {
            point_id: id.into(),
            document_slug: slug.into(),
            chunk_text: format!("chunk {id}"),
            score,
            rerank_score: Some(rerank),
            ..Default::default()
        };
        let attachment = VectorSearchResult {
            source_kind: SourceKind::Attachment,
            attachment_key: Some("files/a.pdf".into()),
            source_page: Some(3),
            ..hit("pdf", "", 0.1, 0.8)
        };
        let ranked = vec![
            hit("a1", "docs/a", 0.2, 0.9),
            attachment.clone(),
            hit("b1", "docs/b", 0.3, 0.7),
            hit("a2", "docs/a", 0.95, 0.6),
        ];
        let section = |slug: &str| {
            (
                (slug.to_string(), String::new()),
                vec![VectorSearchResult {
                    chunk_text: format!("whole section of {slug}"),
                    ..Default::default()
                }],
            )
        };

        let expanded = merge_parent_sections(
            ranked,
            HashMap::from([section("docs/a"), section("docs/b")]),
        );

        // The reranker put a1 first: the later a2 joins its section even
        // though its similarity score is higher.
        let ids: Vec<_> = expanded.iter().map(|c| c.point_id.as_str()).collect();
        assert_eq!(ids, ["a1", "pdf", "b1"]);
        assert_eq!(expanded[0].chunk_text, "whole section of docs/a");
        assert_eq!(expanded[0].rerank_score, Some(0.9));
        assert_eq!(expanded[1].chunk_text, attachment.chunk_text);
        assert_eq!(expanded[1].source_page, Some(3));
        assert_eq!(expanded[2].chunk_text, "whole section of docs/b");
    }

    fn make_chunk(id: &str, score: f32) -> VectorSearchResult {
        VectorSearchResult {
            point_id: id.to_string(),
            chunk_text: format!("text for {id}"),
            document_slug: id.to_string(),
            document_title: id.to_string(),
            chunk_index: 0,
            section_path: Vec::new(),
            section_anchor: String::new(),
            score,
            ..Default::default()
        }
    }

    #[test]
    fn merge_subquery_guarantees_top1_per_subquery() {
        let sq_a = vec![
            make_chunk("a1", 0.69),
            make_chunk("a2", 0.68),
            make_chunk("a3", 0.67),
        ];
        let sq_b = vec![
            make_chunk("b1", 0.76),
            make_chunk("b2", 0.75),
            make_chunk("b3", 0.74),
            make_chunk("b4", 0.73),
            make_chunk("b5", 0.72),
        ];

        let (merged, guaranteed) = merge_subquery_chunks(vec![sq_a, sq_b]);
        let ids: Vec<&str> = merged.iter().map(|c| c.point_id.as_str()).collect();
        assert!(
            ids.contains(&"a1"),
            "top chunk from sub-query A must be present: {ids:?}"
        );
        assert!(
            ids.contains(&"b1"),
            "top chunk from sub-query B must be present: {ids:?}"
        );
        assert_eq!(guaranteed, vec!["a1", "b1"]);
    }

    #[test]
    fn merge_subquery_deduplicates_cross_subquery() {
        let sq_a = vec![make_chunk("shared", 0.80), make_chunk("a1", 0.70)];
        let sq_b = vec![make_chunk("shared", 0.75), make_chunk("b1", 0.65)];

        let (merged, _) = merge_subquery_chunks(vec![sq_a, sq_b]);
        let count = merged.iter().filter(|c| c.point_id == "shared").count();
        assert_eq!(
            count, 1,
            "shared chunk must appear exactly once: {merged:?}"
        );
    }

    #[test]
    fn merge_subquery_rrf_boosts_cross_subquery_chunks() {
        let sq_a = vec![make_chunk("unique", 0.90), make_chunk("cross", 0.80)];
        let sq_b = vec![make_chunk("cross", 0.75), make_chunk("other", 0.70)];

        let (merged, _) = merge_subquery_chunks(vec![sq_a, sq_b]);

        // "unique" is guaranteed (top of SQ-A), so it comes first.
        // After guaranteed slots, "cross" must outrank "other" due to multi-subquery RRF.
        let pos_cross = merged.iter().position(|c| c.point_id == "cross").unwrap();
        let pos_other = merged.iter().position(|c| c.point_id == "other").unwrap();
        assert!(
            pos_cross < pos_other,
            "cross should rank above other: {merged:?}"
        );
    }

    #[test]
    fn take_with_guarantee_keeps_guaranteed_after_reorder() {
        // Simulate hybrid fusion pushing guaranteed chunk "a1" to position 5
        // (beyond the limit of 3), which plain .take(3) would drop.
        let candidates = vec![
            make_chunk("b1", 0.80),
            make_chunk("b2", 0.78),
            make_chunk("b3", 0.76),
            make_chunk("b4", 0.74),
            make_chunk("a1", 0.69), // guaranteed but pushed to index 4
        ];
        let guaranteed = vec!["a1".to_string(), "b1".to_string()];

        let result = take_with_guarantee(candidates, &guaranteed, 3);
        let ids: Vec<&str> = result.iter().map(|c| c.point_id.as_str()).collect();

        assert_eq!(result.len(), 3);
        assert!(
            ids.contains(&"a1"),
            "guaranteed a1 must survive truncation: {ids:?}"
        );
        assert!(
            ids.contains(&"b1"),
            "guaranteed b1 must survive truncation: {ids:?}"
        );
    }

    #[test]
    fn take_with_guarantee_single_subquery_behaves_like_take() {
        let candidates = vec![
            make_chunk("c1", 0.90),
            make_chunk("c2", 0.80),
            make_chunk("c3", 0.70),
        ];

        // No guaranteed ids (single sub-query path)
        let result = take_with_guarantee(candidates.clone(), &[], 2);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].point_id, "c1");
        assert_eq!(result[1].point_id, "c2");
    }

    #[test]
    fn select_history_for_prompt_keeps_most_recent_suffix_within_budget() {
        let history = vec![
            ChatMessage {
                id: "m1".into(),
                session_id: "s1".into(),
                role: "user".into(),
                content: "12345".into(),
                sources: None,
                status: Default::default(),
                cited_sources: None,
                created_at: Utc::now(),
            },
            ChatMessage {
                id: "m2".into(),
                session_id: "s1".into(),
                role: "assistant".into(),
                content: "6789".into(),
                sources: None,
                status: Default::default(),
                cited_sources: None,
                created_at: Utc::now(),
            },
            ChatMessage {
                id: "m3".into(),
                session_id: "s1".into(),
                role: "user".into(),
                content: "abc".into(),
                sources: None,
                status: Default::default(),
                cited_sources: None,
                created_at: Utc::now(),
            },
        ];

        let trimmed = select_history_for_prompt(&history, 7);
        let ids: Vec<_> = trimmed.iter().map(|msg| msg.id.as_str()).collect();

        assert_eq!(ids, vec!["m2", "m3"]);
    }

    #[test]
    fn build_context_prompt_truncates_to_budget_and_preserves_markers() {
        let results = vec![VectorSearchResult {
            document_slug: "docs/a".into(),
            document_title: "Doc A".into(),
            chunk_text: "abcdefghijklmnopqrstuvwxyz".into(),
            ..Default::default()
        }];

        let (context, used) = build_context_prompt(&results, 80);

        assert_eq!(used, 1);
        assert!(context.chars().count() <= 80);
        assert!(context.starts_with("--- BEGIN DOCUMENT [1]: Doc A (docs/a) ---\n"));
        assert!(context.ends_with("\n--- END DOCUMENT ---"));
    }

    fn passage(slug: &str, section: &str, text: &str, score: f32) -> VectorSearchResult {
        VectorSearchResult {
            document_slug: slug.into(),
            document_title: format!("Title {slug}"),
            section_path: vec![section.into()],
            section_anchor: section.to_lowercase(),
            chunk_text: text.into(),
            score,
            ..Default::default()
        }
    }

    /// `(number, body)` of each context document, in prompt order.
    fn context_blocks(context: &str) -> Vec<(u32, &str)> {
        context
            .split("--- BEGIN DOCUMENT ")
            .skip(1)
            .map(|block| {
                let number = block[1..block.find(']').unwrap()].parse().unwrap();
                let body = block.split_once(" ---\n").unwrap().1;
                (number, body.split_once("\n--- END DOCUMENT ---").unwrap().0)
            })
            .collect()
    }

    #[test]
    fn context_and_sources_follow_the_ranking_not_the_similarity_score() {
        // The ranking contradicts every score, and docs/b's section comes back
        // after an attachment page.
        let results = vec![
            passage("docs/b", "Setup", "b1", 0.4),
            VectorSearchResult {
                document_title: "guide.pdf".into(),
                chunk_text: "pdf page".into(),
                source_kind: SourceKind::Attachment,
                attachment_key: Some("att/guide.pdf".into()),
                source_page: Some(3),
                score: 0.6,
                ..Default::default()
            },
            passage("docs/b", "Setup", "b2", 0.95),
            passage("docs/a", "Intro", "a1", 0.9),
        ];
        let sources = build_source_references(&results);
        let (context, used) = build_context_prompt(&results, MAX_CONTEXT_PROMPT_CHARS);

        assert_eq!(used, results.len());
        assert_eq!(
            sources
                .iter()
                .map(|s| (s.number, s.document_title.as_str()))
                .collect::<Vec<_>>(),
            [
                (Some(1), "Title docs/b"),
                (Some(2), "guide.pdf"),
                (Some(3), "Title docs/a")
            ]
        );
        assert_eq!(
            context_blocks(&context),
            [(1, "b1"), (2, "pdf page"), (1, "b2"), (3, "a1")]
        );
    }

    #[test]
    fn context_headers_name_the_section_and_the_attachment_page() {
        let attachment = |page| VectorSearchResult {
            document_title: "guide.pdf".into(),
            source_kind: SourceKind::Attachment,
            attachment_key: Some("att/guide.pdf".into()),
            source_page: page,
            ..Default::default()
        };
        let mut nested = passage("docs/a", "Setup", "", 0.5);
        nested.section_path.push("On `staging` {#staging}".into());

        assert_eq!(
            context_label(&nested),
            "Title docs/a > Setup > On staging (docs/a)"
        );
        assert_eq!(context_label(&attachment(Some(3))), "guide.pdf, p. 3");
        assert_eq!(context_label(&attachment(None)), "guide.pdf");
    }

    #[test]
    fn passages_cut_by_the_context_budget_are_not_listed_as_sources() {
        let results = vec![
            passage("docs/a", "Intro", &"a".repeat(100), 0.1),
            passage("docs/b", "Intro", &"b".repeat(100), 0.2),
            passage("docs/a", "Intro", &"c".repeat(100), 0.3),
            passage("docs/c", "Intro", &"d".repeat(100), 0.9),
        ];
        // Room for the first passage and part of the second.
        let (context, used) = build_context_prompt(&results, 280);
        let sources = build_source_references(&results[..used]);

        assert!(context.chars().count() <= 280);
        assert_eq!(
            sources
                .iter()
                .map(|s| (s.number, s.document_slug.as_str()))
                .collect::<Vec<_>>(),
            [(Some(1), "docs/a"), (Some(2), "docs/b")]
        );
        let numbers: Vec<_> = context_blocks(&context).iter().map(|b| b.0).collect();
        assert_eq!(numbers, [1, 2]);
    }

    fn stream_chunk(
        content: Option<&str>,
        finish_reason: Option<&str>,
    ) -> CreateChatCompletionStreamResponse {
        serde_json::from_value(serde_json::json!({
            "id": "chatcmpl-1",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "test-model",
            "choices": [{
                "index": 0,
                "delta": { "content": content },
                "finish_reason": finish_reason,
            }],
        }))
        .unwrap()
    }

    fn usage_chunk(prompt: u32, completion: u32) -> CreateChatCompletionStreamResponse {
        serde_json::from_value(serde_json::json!({
            "id": "chatcmpl-1",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "test-model",
            "choices": [],
            "usage": {
                "prompt_tokens": prompt,
                "completion_tokens": completion,
                "total_tokens": prompt + completion,
            },
        }))
        .unwrap()
    }

    fn msg(id: &str, role: &str, content: &str, status: ChatMessageStatus) -> ChatMessage {
        ChatMessage {
            id: id.into(),
            session_id: "s1".into(),
            role: role.into(),
            content: content.into(),
            sources: None,
            status,
            cited_sources: None,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn stream_closed_without_finish_reason_is_interrupted() {
        // A proxy timing out mid-answer closes the stream cleanly: no error,
        // just no finish reason. That must not pass for a complete answer.
        let mut answer = AnswerAccumulator::default();
        assert_eq!(answer.push(&stream_chunk(Some("Il"), None)), vec!["Il"]);
        assert_eq!(answer.content, "Il");
        assert_eq!(answer.status(), ChatMessageStatus::Interrupted);
    }

    #[test]
    fn stream_with_finish_reason_is_complete() {
        let mut answer = AnswerAccumulator::default();
        answer.push(&stream_chunk(Some("Il servizio "), None));
        answer.push(&stream_chunk(Some("usa Kafka."), None));
        answer.push(&stream_chunk(None, Some("stop")));
        answer.push(&usage_chunk(1200, 42));
        assert_eq!(answer.content, "Il servizio usa Kafka.");
        assert_eq!(answer.status(), ChatMessageStatus::Complete);
        assert!(!answer.hit_output_cap);
        assert_eq!(answer.usage.as_ref().unwrap().completion_tokens, 42);
    }

    #[test]
    fn usage_reported_after_the_finish_chunk_is_kept() {
        // Shape observed from an OpenAI-compatible gateway: the usage chunk
        // comes after the `stop` chunk and still carries one choice, with an
        // empty delta and no finish reason.
        let usage_with_choice: CreateChatCompletionStreamResponse =
            serde_json::from_value(serde_json::json!({
                "id": "chatcmpl-1",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": "test-model",
                "choices": [{ "index": 0, "delta": {}, "finish_reason": null }],
                "usage": {
                    "prompt_tokens": 1830,
                    "completion_tokens": 211,
                    "total_tokens": 2041,
                    "completion_tokens_details": { "reasoning_tokens": 0 },
                },
            }))
            .unwrap();
        let mut answer = AnswerAccumulator::default();
        answer.push(&stream_chunk(Some("Ciao"), None));
        answer.push(&stream_chunk(None, Some("stop")));
        answer.push(&usage_with_choice);
        assert_eq!(answer.status(), ChatMessageStatus::Complete);
        let usage = answer.usage.as_ref().expect("usage kept");
        assert_eq!((usage.prompt_tokens, usage.completion_tokens), (1830, 211));
    }

    #[test]
    fn stream_stopped_at_output_cap_is_complete_but_flagged() {
        let mut answer = AnswerAccumulator::default();
        answer.push(&stream_chunk(Some("Long answer"), Some("length")));
        assert_eq!(answer.status(), ChatMessageStatus::Complete);
        assert!(answer.hit_output_cap);
    }

    #[test]
    fn empty_stream_is_interrupted() {
        assert_eq!(
            AnswerAccumulator::default().status(),
            ChatMessageStatus::Interrupted
        );
    }

    #[test]
    fn prompt_history_drops_unfinished_answers() {
        let history = vec![
            msg(
                "u1",
                "user",
                "Come funziona il device service?",
                ChatMessageStatus::Complete,
            ),
            msg("a1", "assistant", "Il", ChatMessageStatus::Interrupted),
            msg(
                "u2",
                "user",
                "E il log inject?",
                ChatMessageStatus::Complete,
            ),
            msg("a2", "assistant", "Partial", ChatMessageStatus::Error),
            msg(
                "a3",
                "assistant",
                "Full answer",
                ChatMessageStatus::Complete,
            ),
        ];
        let kept: Vec<_> = prompt_history(history).into_iter().map(|m| m.id).collect();
        assert_eq!(kept, vec!["u1", "u2", "a3"]);
    }

    #[test]
    fn plan_regeneration_returns_question_and_prior_history() {
        let messages = vec![
            msg("u1", "user", "First", ChatMessageStatus::Complete),
            msg("a1", "assistant", "Answer", ChatMessageStatus::Complete),
            msg("u2", "user", "Second", ChatMessageStatus::Complete),
            msg("a2", "assistant", "Il", ChatMessageStatus::Interrupted),
        ];
        let (history, question) = plan_regeneration(messages, "a2").unwrap();
        assert_eq!(question, "Second");
        let ids: Vec<_> = history.into_iter().map(|m| m.id).collect();
        assert_eq!(ids, vec!["u1", "a1"]);
    }

    #[test]
    fn plan_regeneration_rejects_complete_or_older_answers() {
        let messages = vec![
            msg("u1", "user", "First", ChatMessageStatus::Complete),
            msg("a1", "assistant", "Il", ChatMessageStatus::Interrupted),
            msg("u2", "user", "Second", ChatMessageStatus::Complete),
            msg("a2", "assistant", "Done", ChatMessageStatus::Complete),
        ];
        // Not the last message.
        assert!(plan_regeneration(messages.clone(), "a1").is_err());
        // Complete answers are not replaced.
        assert!(plan_regeneration(messages, "a2").is_err());
        // An answer without a question before it.
        let orphan = vec![msg("a1", "assistant", "Il", ChatMessageStatus::Interrupted)];
        assert!(plan_regeneration(orphan, "a1").is_err());
    }

    #[test]
    fn done_event_serializes_status() {
        let event = ChatEvent::Done {
            message_id: Some("m1".into()),
            status: ChatMessageStatus::Interrupted,
            cited_sources: vec![2, 1],
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "done");
        assert_eq!(json["status"], "interrupted");
        assert_eq!(json["cited_sources"], serde_json::json!([2, 1]));
    }
}

#[cfg(test)]
#[path = "chat_retrieval_tests.rs"]
mod retrieval_tests;
