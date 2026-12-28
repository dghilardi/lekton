use std::sync::Arc;

use async_openai::{
    config::OpenAIConfig,
    types::embeddings::{CreateEmbeddingRequest, EmbeddingInput},
    Client,
};
use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt};
use gcp_auth::TokenProvider;
use serde::{Deserialize, Serialize};

use crate::config::RagConfig;
use crate::error::AppError;
use crate::rag::client::{build_embedding_oai_client, embedding_backoff, format_llm_error};
use crate::usage;
use crate::usage::UsageKey;
use backoff::backoff::Backoff;

const DEFAULT_VERTEX_LOCATION: &str = "us-central1";
const GCP_SCOPE_CLOUD_PLATFORM: &str = "https://www.googleapis.com/auth/cloud-platform";
/// Vertex takes one text for each request with the Gemini models, so a long
/// page would wait for its passages one by one.
const VERTEX_CONCURRENT_REQUESTS: usize = 8;
/// Most OpenAI-compatible embedding APIs (e.g. OpenAI itself) cap batch requests at 100 inputs.
const OPENAI_EMBEDDING_BATCH_SIZE: usize = 100;

// ── Trait ─────────────────────────────────────────────────────────────────────

/// What a text is for. Retrieval models give a passage and a question about it
/// close vectors only when they know which is which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbedPurpose {
    /// A passage to find, or a text written like one (HyDE).
    Document,
    /// A question to search with.
    Query,
}

#[async_trait]
pub trait EmbeddingService: Send + Sync {
    /// Embed one or more texts and return the corresponding vectors.
    ///
    /// `key` says who the spend belongs to. It is a parameter rather than a
    /// property of the service because the same instance serves both indexing,
    /// which has no caller, and chat queries, which have one — and charging a
    /// user's query to the background pool (or the reverse) makes the usage
    /// report unable to answer the question it exists for.
    async fn embed(
        &self,
        key: &UsageKey,
        purpose: EmbedPurpose,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, AppError>;
}

/// Puts the configured prefix before each text, for the models that tell
/// documents and queries apart by it.
struct PrefixedEmbedding {
    inner: Arc<dyn EmbeddingService>,
    document_prefix: String,
    query_prefix: String,
}

#[async_trait]
impl EmbeddingService for PrefixedEmbedding {
    async fn embed(
        &self,
        key: &UsageKey,
        purpose: EmbedPurpose,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, AppError> {
        let prefix = match purpose {
            EmbedPurpose::Document => &self.document_prefix,
            EmbedPurpose::Query => &self.query_prefix,
        };
        let texts: Vec<String> = texts.iter().map(|text| format!("{prefix}{text}")).collect();
        self.inner.embed(key, purpose, &texts).await
    }
}

// ── OpenAI-compatible implementation ─────────────────────────────────────────

pub struct OpenAICompatibleEmbedding {
    client: Client<OpenAIConfig>,
    model: String,
}

impl OpenAICompatibleEmbedding {
    pub fn from_rag_config(config: &RagConfig) -> Result<Self, AppError> {
        if config.embedding_url.is_empty() {
            return Err(AppError::Internal(
                "embedding_url is required for RAG".into(),
            ));
        }

        Ok(Self {
            client: build_embedding_oai_client(
                &config.embedding_url,
                &config.embedding_api_key,
                &config.embedding_headers,
            )?,
            model: config.embedding_model.clone(),
        })
    }
}

#[async_trait]
impl EmbeddingService for OpenAICompatibleEmbedding {
    /// This API has no field for the purpose: see [`PrefixedEmbedding`].
    async fn embed(
        &self,
        key: &UsageKey,
        _purpose: EmbedPurpose,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, AppError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        usage::guard::require_headroom(key)?;

        let mut result = Vec::with_capacity(texts.len());

        for batch in texts.chunks(OPENAI_EMBEDDING_BATCH_SIZE) {
            let request = CreateEmbeddingRequest {
                model: self.model.clone(),
                input: EmbeddingInput::StringArray(batch.to_vec()),
                encoding_format: None,
                user: None,
                dimensions: None,
            };

            let response = self
                .client
                .embeddings()
                .create(request)
                .await
                .map_err(|e| {
                    AppError::Internal(format!(
                        "embedding request failed: {}",
                        format_llm_error(&e)
                    ))
                })?;

            usage::record(
                key,
                usage::LlmFeature::Embedding,
                &self.model,
                usage::TokenUsage {
                    prompt: u64::from(response.usage.prompt_tokens),
                    completion: 0,
                    estimated: false,
                },
            );

            // Sort by index to guarantee ordering matches input
            let mut embeddings = response.data;
            embeddings.sort_by_key(|e| e.index);

            result.extend(embeddings.into_iter().map(|e| e.embedding));
        }

        tracing::info!(
            sent = texts.len(),
            received = result.len(),
            dims = result.first().map(|v| v.len()).unwrap_or(0),
            "embed: Ollama response"
        );
        Ok(result)
    }
}

// ── Vertex AI implementation ──────────────────────────────────────────────────

pub struct VertexAIEmbedding {
    auth_manager: Arc<dyn TokenProvider>,
    client: reqwest::Client,
    project_id: String,
    location: String,
    model: String,
    dimensions: u32,
    endpoint_url: String,
}

impl VertexAIEmbedding {
    pub async fn from_rag_config(config: &RagConfig) -> Result<Self, AppError> {
        let location = if config.embedding_vertex_location.is_empty() {
            DEFAULT_VERTEX_LOCATION.to_string()
        } else {
            config.embedding_vertex_location.clone()
        };
        let auth_manager = gcp_auth::provider().await.map_err(|e| {
            AppError::Internal(format!(
                "failed to initialize Vertex AI auth for embedding: {e}"
            ))
        })?;
        Ok(Self {
            auth_manager,
            client: crate::net::http_client(),
            project_id: config.embedding_vertex_project_id.clone(),
            location: location.clone(),
            model: vertex_embedding_model_id(&config.embedding_model),
            dimensions: config.embedding_dimensions,
            endpoint_url: vertex_embedding_endpoint_url(
                &config.embedding_vertex_project_id,
                &location,
                &config.embedding_model,
            ),
        })
    }
}

#[async_trait]
impl EmbeddingService for VertexAIEmbedding {
    async fn embed(
        &self,
        key: &UsageKey,
        purpose: EmbedPurpose,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, AppError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        usage::guard::require_headroom(key)?;

        let token = self
            .auth_manager
            .token(&[GCP_SCOPE_CLOUD_PLATFORM])
            .await
            .map_err(|e| {
                AppError::Internal(format!("failed to acquire Vertex AI embedding token: {e}"))
            })?;

        let requests: Vec<_> = texts
            .chunks(vertex_embedding_batch_size(&self.model))
            .map(|batch| self.embed_batch(key, purpose, batch, token.as_str()))
            .collect();
        // `buffered` keeps the order of the texts.
        let vectors: Vec<_> = futures::stream::iter(requests)
            .buffered(VERTEX_CONCURRENT_REQUESTS)
            .try_collect()
            .await?;
        Ok(vectors.into_iter().flatten().collect())
    }
}

impl VertexAIEmbedding {
    /// The vectors of the texts that fit in one request.
    async fn embed_batch(
        &self,
        key: &UsageKey,
        purpose: EmbedPurpose,
        batch: &[String],
        token: &str,
    ) -> Result<Vec<Vec<f32>>, AppError> {
        let request = vertex_embedding_request(batch, purpose, self.dimensions);
        // Rate limits and server errors are retried like the
        // OpenAI-compatible client does (see `embedding_backoff`).
        let mut backoff = embedding_backoff();
        let response = loop {
            let response = self
                .client
                .post(&self.endpoint_url)
                .bearer_auth(token)
                .json(&request)
                .send()
                .await
                .map_err(|e| {
                    AppError::Internal(format!(
                        "Vertex AI embedding request failed for project '{}' in '{}': {e}",
                        self.project_id, self.location
                    ))
                })?;

            let status = response.status();
            if status.is_success() {
                break response;
            }
            let retryable =
                status == reqwest::StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if retryable {
                if let Some(wait) = backoff.next_backoff() {
                    tracing::debug!(%status, ?wait, "Vertex AI embedding: retrying");
                    tokio::time::sleep(wait).await;
                    continue;
                }
            }
            let body = response.text().await.unwrap_or_default();
            return Err(vertex_embedding_error(&self.model, status, &body));
        };

        let response: VertexEmbeddingResponse = response.json().await.map_err(|e| {
            AppError::Internal(format!("Vertex AI embedding response parse error: {e}"))
        })?;
        usage::record(
            key,
            usage::LlmFeature::Embedding,
            &self.model,
            match response.token_count() {
                Some(prompt) => usage::TokenUsage {
                    prompt,
                    completion: 0,
                    estimated: false,
                },
                None => usage::estimate(batch.iter().map(String::len).sum(), 0),
            },
        );

        let vectors = response.into_vectors()?;
        if vectors.len() != batch.len() {
            return Err(AppError::Internal(format!(
                "Vertex AI embedding returned {} vectors for {} inputs",
                vectors.len(),
                batch.len()
            )));
        }
        Ok(vectors)
    }
}

#[derive(Debug, Serialize, PartialEq)]
struct VertexEmbeddingRequest {
    instances: Vec<VertexEmbeddingInstance>,
    parameters: VertexEmbeddingParameters,
}

#[derive(Debug, Serialize, PartialEq)]
struct VertexEmbeddingInstance {
    content: String,
    /// Vertex takes every text for a query when this is missing.
    task_type: &'static str,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct VertexEmbeddingParameters {
    auto_truncate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_dimensionality: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct VertexEmbeddingResponse {
    predictions: Vec<VertexEmbeddingPrediction>,
}

#[derive(Debug, Deserialize)]
struct VertexEmbeddingPrediction {
    embeddings: Option<VertexEmbeddingValues>,
}

#[derive(Debug, Deserialize)]
struct VertexEmbeddingValues {
    values: Vec<f32>,
    #[serde(default)]
    statistics: Option<VertexEmbeddingStatistics>,
}

/// Per-prediction counters returned by the Vertex predict API. Verified against
/// `gemini-embedding-001` (2026-08-01): `embeddings.statistics.token_count`.
#[derive(Debug, Deserialize)]
struct VertexEmbeddingStatistics {
    #[serde(default)]
    token_count: Option<u64>,
}

impl VertexEmbeddingResponse {
    /// Tokens billed for this batch, or `None` when the API reported none —
    /// in which case the caller estimates rather than counting the batch free.
    fn token_count(&self) -> Option<u64> {
        let counts: Vec<u64> = self
            .predictions
            .iter()
            .filter_map(|prediction| prediction.embeddings.as_ref())
            .filter_map(|embedding| embedding.statistics.as_ref())
            .filter_map(|statistics| statistics.token_count)
            .collect();

        (!counts.is_empty()).then(|| counts.into_iter().sum())
    }

    fn into_vectors(self) -> Result<Vec<Vec<f32>>, AppError> {
        self.predictions
            .into_iter()
            .enumerate()
            .map(|(index, prediction)| {
                prediction
                    .embeddings
                    .map(|embedding| embedding.values)
                    .ok_or_else(|| {
                        AppError::Internal(format!(
                            "Vertex AI embedding response missing embeddings at index {index}"
                        ))
                    })
            })
            .collect()
    }
}

/// The error for a failed Vertex AI embedding call. A rate limit that outlasted
/// the retries is reported as one, so the caller is told to try again later
/// instead of seeing a server fault.
fn vertex_embedding_error(model: &str, status: reqwest::StatusCode, body: &str) -> AppError {
    if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        tracing::warn!("Vertex AI embedding rate limit for model '{model}': {body}");
        return AppError::TooManyRequests(
            "The AI provider is rate limiting requests. Please try again in a moment.".into(),
        );
    }
    AppError::Internal(format!(
        "Vertex AI embedding request failed for model '{model}' with {status}: {body}"
    ))
}

fn vertex_embedding_request(
    texts: &[String],
    purpose: EmbedPurpose,
    dimensions: u32,
) -> VertexEmbeddingRequest {
    // The `title` field stays out: the title is already in the text of a chunk.
    let task_type = match purpose {
        EmbedPurpose::Document => "RETRIEVAL_DOCUMENT",
        EmbedPurpose::Query => "RETRIEVAL_QUERY",
    };
    VertexEmbeddingRequest {
        instances: texts
            .iter()
            .map(|content| VertexEmbeddingInstance {
                content: content.clone(),
                task_type,
            })
            .collect(),
        parameters: VertexEmbeddingParameters {
            auto_truncate: true,
            output_dimensionality: (dimensions > 0).then_some(dimensions),
        },
    }
}

fn vertex_embedding_endpoint_url(project_id: &str, location: &str, model: &str) -> String {
    let host = if location == "global" {
        "https://aiplatform.googleapis.com".to_string()
    } else {
        format!("https://{location}-aiplatform.googleapis.com")
    };
    let model = vertex_embedding_model_id(model);

    format!(
        "{host}/v1/projects/{project_id}/locations/{location}/publishers/google/models/{model}:predict"
    )
}

fn vertex_embedding_model_id(model: &str) -> String {
    let model = model.trim();
    if let Some((_, model_id)) = model.rsplit_once("/models/") {
        return model_id.to_string();
    }

    model.strip_prefix("google/").unwrap_or(model).to_string()
}

fn vertex_embedding_batch_size(model: &str) -> usize {
    let model = vertex_embedding_model_id(model);
    if model.starts_with("gemini-embedding-") {
        1
    } else {
        5
    }
}

// ── Factory ───────────────────────────────────────────────────────────────────

/// Build the appropriate [`EmbeddingService`] from config.
/// Uses Vertex AI when `embedding_vertex_project_id` is set; otherwise OpenAI-compatible.
pub async fn build_embedding_service(
    config: &RagConfig,
) -> Result<Arc<dyn EmbeddingService>, AppError> {
    let inner: Arc<dyn EmbeddingService> = if !config.embedding_vertex_project_id.is_empty() {
        Arc::new(VertexAIEmbedding::from_rag_config(config).await?)
    } else {
        Arc::new(OpenAICompatibleEmbedding::from_rag_config(config)?)
    };
    if config.embedding_document_prefix.is_empty() && config.embedding_query_prefix.is_empty() {
        return Ok(inner);
    }
    Ok(Arc::new(PrefixedEmbedding {
        inner,
        document_prefix: config.embedding_document_prefix.clone(),
        query_prefix: config.embedding_query_prefix.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ChatStepConfig, LlmConfig, RagConfig};

    fn make_config(embedding_url: &str) -> RagConfig {
        RagConfig {
            qdrant_url: String::new(),
            qdrant_collection: "test".into(),
            embedding_url: embedding_url.into(),
            embedding_model: "nomic-embed-text".into(),
            embedding_dimensions: 768,
            embedding_api_key: String::new(),
            embedding_headers: std::collections::HashMap::new(),
            embedding_vertex_project_id: String::new(),
            embedding_vertex_location: String::new(),
            embedding_document_prefix: String::new(),
            embedding_query_prefix: String::new(),
            embedding_cache_store_text: false,
            embedding_cache_query: false,
            chunk_size_tokens: 256,
            chunk_overlap_tokens: 64,
            expand_to_parent: false,
            hybrid_search_enabled: false,
            retrieval_candidate_limit: 50,
            context_chunk_limit: 5,
            reranker_vertex_project_id: String::new(),
            reranker_vertex_model: String::new(),
            reranker_url: String::new(),
            reranker_model: String::new(),
            reranker_api_key: String::new(),
            reranker_headers: std::collections::HashMap::new(),
            llm: LlmConfig {
                url: String::new(),
                api_key: String::new(),
                model: String::new(),
                headers: std::collections::HashMap::new(),
                vertex_project_id: String::new(),
                vertex_location: String::new(),
            },
            chat: ChatStepConfig {
                model: None,
                url: None,
                api_key: None,
                headers: None,
                vertex_project_id: None,
                vertex_location: None,
                system_prompt_template: String::new(),
                max_output_tokens: 2048,
            },
            analyzer: None,
            hyde: None,
            rewriter: None,
            vlm: None,
            attachment_page_text_threshold: 100,
        }
    }

    #[test]
    fn from_rag_config_fails_with_empty_url() {
        assert!(OpenAICompatibleEmbedding::from_rag_config(&make_config("")).is_err());
    }

    #[test]
    fn from_rag_config_succeeds_with_url() {
        assert!(OpenAICompatibleEmbedding::from_rag_config(&make_config(
            "http://localhost:11434/v1"
        ))
        .is_ok());
    }

    #[test]
    fn from_rag_config_applies_embedding_headers() {
        let mut config = make_config("http://localhost:11434/v1");
        config
            .embedding_headers
            .insert("x_producer".to_string(), "LEKTON".to_string());
        assert!(OpenAICompatibleEmbedding::from_rag_config(&config).is_ok());
    }

    #[test]
    fn vertex_embedding_endpoint_uses_native_predict_api() {
        let url =
            vertex_embedding_endpoint_url("test-project", "europe-west1", "gemini-embedding-001");

        assert_eq!(
            url,
            "https://europe-west1-aiplatform.googleapis.com/v1/projects/test-project/locations/europe-west1/publishers/google/models/gemini-embedding-001:predict"
        );
    }

    #[test]
    fn vertex_embedding_endpoint_uses_global_host_for_global_location() {
        let url =
            vertex_embedding_endpoint_url("test-project", "global", "google/gemini-embedding-001");

        assert_eq!(
            url,
            "https://aiplatform.googleapis.com/v1/projects/test-project/locations/global/publishers/google/models/gemini-embedding-001:predict"
        );
    }

    #[test]
    fn vertex_embedding_model_id_accepts_openai_compatible_prefix() {
        assert_eq!(
            vertex_embedding_model_id("google/gemini-embedding-001"),
            "gemini-embedding-001"
        );
        assert_eq!(
            vertex_embedding_model_id("publishers/google/models/text-embedding-005"),
            "text-embedding-005"
        );
    }

    #[test]
    fn vertex_embedding_request_uses_vertex_schema_and_dimensions() {
        let texts = ["hello".to_string(), "world".to_string()];
        let request = vertex_embedding_request(&texts, EmbedPurpose::Document, 768);
        let value = serde_json::to_value(request).expect("request should serialize");

        assert_eq!(
            value,
            serde_json::json!({
                "instances": [
                    { "content": "hello", "task_type": "RETRIEVAL_DOCUMENT" },
                    { "content": "world", "task_type": "RETRIEVAL_DOCUMENT" }
                ],
                "parameters": {
                    "autoTruncate": true,
                    "outputDimensionality": 768
                }
            })
        );
        let query = vertex_embedding_request(&texts, EmbedPurpose::Query, 768);
        assert_eq!(query.instances[0].task_type, "RETRIEVAL_QUERY");
    }

    struct Echo;

    /// Returns the length of each text as its vector.
    #[async_trait]
    impl EmbeddingService for Echo {
        async fn embed(
            &self,
            _: &UsageKey,
            _: EmbedPurpose,
            texts: &[String],
        ) -> Result<Vec<Vec<f32>>, AppError> {
            Ok(texts.iter().map(|t| vec![t.len() as f32]).collect())
        }
    }

    #[tokio::test]
    async fn each_purpose_gets_its_own_prefix() {
        let service = PrefixedEmbedding {
            inner: Arc::new(Echo),
            document_prefix: "document: ".into(),
            query_prefix: "q: ".into(),
        };
        for (purpose, prefix) in [
            (EmbedPurpose::Document, "document: "),
            (EmbedPurpose::Query, "q: "),
        ] {
            let vectors = service
                .embed(&UsageKey::System, purpose, &["text".to_string()])
                .await
                .unwrap();
            assert_eq!(vectors, [[(prefix.len() + 4) as f32]]);
        }
    }

    struct StaticToken;

    #[async_trait]
    impl TokenProvider for StaticToken {
        async fn token(&self, _: &[&str]) -> Result<Arc<gcp_auth::Token>, gcp_auth::Error> {
            Ok(Arc::new(
                serde_json::from_value(
                    serde_json::json!({ "access_token": "t", "expires_in": 3600 }),
                )
                .unwrap(),
            ))
        }
        async fn project_id(&self) -> Result<Arc<str>, gcp_auth::Error> {
            Ok("test-project".into())
        }
    }

    /// A Vertex endpoint that rate-limits the first `throttled` calls.
    async fn vertex_embedding_with_throttle(
        throttled: usize,
    ) -> (VertexAIEmbedding, Arc<std::sync::atomic::AtomicUsize>) {
        use axum::{http::StatusCode, routing::post, Json, Router};
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let app = Router::new().route(
            "/predict",
            post(move || {
                let call = counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    if call < throttled {
                        (StatusCode::TOO_MANY_REQUESTS, Json(serde_json::json!({})))
                    } else {
                        (
                            StatusCode::OK,
                            Json(serde_json::json!({
                                "predictions": [{ "embeddings": { "values": [1.0, 2.0] } }]
                            })),
                        )
                    }
                }
            }),
        );
        (vertex_embedding_at(app).await, calls)
    }

    /// The service on a mock endpoint, `/predict`.
    async fn vertex_embedding_at(app: axum::Router) -> VertexAIEmbedding {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint_url = format!("http://{}/predict", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        VertexAIEmbedding {
            auth_manager: Arc::new(StaticToken),
            client: reqwest::Client::new(),
            project_id: "test-project".into(),
            location: "us-central1".into(),
            model: "gemini-embedding-001".into(),
            dimensions: 2,
            endpoint_url,
        }
    }

    #[tokio::test]
    async fn vertex_requests_run_together_and_keep_the_order_of_the_texts() {
        use axum::{routing::post, Json, Router};

        // Each text is a number. The first ones take the longest.
        let app = Router::new().route(
            "/predict",
            post(|Json(body): Json<serde_json::Value>| async move {
                let n: u64 = body["instances"][0]["content"]
                    .as_str()
                    .unwrap()
                    .parse()
                    .unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(100 - n * 5)).await;
                Json(serde_json::json!({
                    "predictions": [{ "embeddings": { "values": [n] } }]
                }))
            }),
        );
        let service = vertex_embedding_at(app).await;
        let texts: Vec<String> = (0..20).map(|n| n.to_string()).collect();
        let start = std::time::Instant::now();
        let vectors = service
            .embed(&UsageKey::System, EmbedPurpose::Document, &texts)
            .await
            .unwrap();
        assert_eq!(vectors, (0..20).map(|n| vec![n as f32]).collect::<Vec<_>>());
        // One by one they would take more than a second.
        assert!(start.elapsed() < std::time::Duration::from_millis(800));
    }

    #[tokio::test]
    async fn vertex_embedding_retries_a_rate_limit() {
        let (service, calls) = vertex_embedding_with_throttle(2).await;
        let vectors = service
            .embed(
                &UsageKey::System,
                EmbedPurpose::Query,
                &["hello".to_string()],
            )
            .await
            .expect("the call should succeed after the rate limit clears");
        assert_eq!(vectors, vec![vec![1.0, 2.0]]);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn vertex_rate_limit_is_reported_as_too_many_requests() {
        assert!(matches!(
            vertex_embedding_error("m", reqwest::StatusCode::TOO_MANY_REQUESTS, "quota"),
            AppError::TooManyRequests(_)
        ));
        assert!(matches!(
            vertex_embedding_error("m", reqwest::StatusCode::BAD_REQUEST, "bad"),
            AppError::Internal(_)
        ));
    }

    #[test]
    fn vertex_embedding_batch_size_respects_vertex_limits() {
        assert_eq!(vertex_embedding_batch_size("gemini-embedding-001"), 1);
        assert_eq!(
            vertex_embedding_batch_size("google/gemini-embedding-001"),
            1
        );
        assert_eq!(vertex_embedding_batch_size("text-embedding-005"), 5);
    }

    #[test]
    fn vertex_embedding_response_extracts_vectors_in_provider_order() {
        let response: VertexEmbeddingResponse = serde_json::from_value(serde_json::json!({
            "predictions": [
                { "embeddings": { "values": [1.0, 2.0] } },
                { "embeddings": { "values": [3.0, 4.0] } }
            ]
        }))
        .expect("response should parse");

        assert_eq!(
            response.into_vectors().expect("vectors should extract"),
            vec![vec![1.0, 2.0], vec![3.0, 4.0]]
        );
    }

    #[test]
    fn vertex_embedding_response_sums_reported_token_counts() {
        // Shape verified against gemini-embedding-001 on 2026-08-01.
        let response: VertexEmbeddingResponse = serde_json::from_value(serde_json::json!({
            "predictions": [
                { "embeddings": { "statistics": { "truncated": false, "token_count": 5 },
                                  "values": [1.0] } },
                { "embeddings": { "statistics": { "truncated": false, "token_count": 7 },
                                  "values": [2.0] } }
            ]
        }))
        .expect("response should parse");

        assert_eq!(response.token_count(), Some(12));
    }

    #[test]
    fn vertex_embedding_response_reports_no_token_count_when_absent() {
        // Without statistics the caller must estimate rather than bill zero.
        let response: VertexEmbeddingResponse = serde_json::from_value(serde_json::json!({
            "predictions": [{ "embeddings": { "values": [1.0] } }]
        }))
        .expect("response should parse");

        assert_eq!(response.token_count(), None);
    }

    #[test]
    fn vertex_embedding_response_rejects_missing_embeddings() {
        let response: VertexEmbeddingResponse = serde_json::from_value(serde_json::json!({
            "predictions": [
                { "embeddings": { "values": [1.0, 2.0] } },
                {}
            ]
        }))
        .expect("response should parse");

        let error = response
            .into_vectors()
            .expect_err("missing embeddings should fail");

        assert!(error
            .to_string()
            .contains("Vertex AI embedding response missing embeddings at index 1"));
    }
}
