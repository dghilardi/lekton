//! MCP server exposing Lekton documentation and prompt tools.
//!
//! Documentation tools exposed to MCP clients:
//!
//! - **`get_index`** — legacy helper that returns the document tree with slugs, titles, and resource URIs.
//! - **`search_documents`** — the retrieval pipeline of the chat, without its LLM steps.
//!
//! Documentation is exposed primarily as native MCP resources under the
//! `lekton://docs/` URI scheme, so clients can enumerate and read full documents
//! directly without going through a read tool.
//!
//! Prompt tools exposed to MCP clients:
//!
//! - **`list_prompts`** — returns the visible prompt catalog.
//! - **`get_prompt`** — retrieves one prompt by slug.
//! - **`search_prompts`** — searches prompt metadata.
//! - **`get_context_prompts`** — returns the prompt set that should be included in the caller context.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::*,
    schemars,
    service::RequestContext,
    tool, tool_router, ErrorData as McpError, RoleServer, ServerHandler,
};

use crate::api::feedback_audit::FeedbackAudit;
use crate::app::FeatureFlags;
use crate::auth::authorization::{Permission, Scope};
use crate::auth::guard::{
    feedback_scope, Authority, FeedbackAccess, PermissionGuard, SourceAccess,
};
use crate::auth::models::UserContext;
use crate::db::asset_repository::AssetRepository;
use crate::db::audit_repository::{AuditRepository, FeedbackAction, Outcome};
use crate::db::documentation_feedback_models::{
    DeliveryStatus, DocumentationFeedback, DocumentationFeedbackKind, DocumentationFeedbackStatus,
    FeedbackDelivery, DELIVERY_TRAILER,
};
use crate::db::documentation_feedback_repository::{
    DocumentationFeedbackListParams, DocumentationFeedbackPage, DocumentationFeedbackRepository,
};
use crate::db::models::{Document, DocumentReference, Schema, SchemaVersion};
use crate::db::prompt_models::{ContextCost, Prompt, PromptStatus, PromptVariable};
use crate::db::prompt_repository::PromptRepository;
use crate::db::repository::DocumentRepository;
use crate::db::schema_repository::SchemaRepository;
use crate::db::source_models::DocumentSource;
use crate::db::source_repository::DocumentSourceRepository;
use crate::db::user_prompt_preference_repository::UserPromptPreferenceRepository;
use crate::error::AppError;
use crate::rag::retrieval::{RetrievalEngine, RetrievalMode};
use crate::rag::vectorstore::{SearchFilter, SourceKind, VectorSearchResult};
use crate::rendering::sections::{OutlineEntry, Sections};
use crate::storage::client::StorageClient;

use super::ranking::{method_verbs, most_relevant, QueryWords};

// ── Tool parameter schemas ──────────────────────────────────────────────────

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchDocsParams {
    /// What to look for: a question in natural language, or exact terms.
    pub query: String,
    /// Maximum number of results to return (default: 5, max: 20).
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// How to search (default: hybrid).
    #[serde(default)]
    pub mode: SearchMode,
    /// Only results with at least one of these tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Only pages imported from this source. Leaves attachments out.
    #[serde(default)]
    pub source_id: Option<String>,
    /// Only pages whose slug starts with this text (e.g. "guides/"). Leaves
    /// attachments out.
    #[serde(default)]
    pub slug_prefix: Option<String>,
    /// Only passages of pages or of attached files.
    #[serde(default)]
    pub source_kind: Option<SourceKindFilter>,
    /// Return the whole section of each passage from a page instead of the
    /// passage (default: false). Uses more context.
    #[serde(default)]
    pub expand_to_section: bool,
}

/// How `search_documents` searches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
pub enum SearchMode {
    /// By meaning and by words, where the portal has a search index.
    #[default]
    Hybrid,
    /// By meaning only.
    Semantic,
    /// Only passages with the exact words of the query, such as an error code.
    /// Double quotes keep words together.
    Lexical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
#[schemars(inline)]
pub enum SourceKindFilter {
    Document,
    Attachment,
}

impl SearchDocsParams {
    /// The retrieval filter. Empty values, which some clients send for the
    /// parameters they leave out, do not filter.
    fn filter(&self) -> Result<SearchFilter, McpError> {
        let given = |value: &str| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_string())
        };
        let filter = SearchFilter {
            tags: self.tags.iter().filter_map(|tag| given(tag)).collect(),
            source_id: self.source_id.as_deref().and_then(given),
            slug_prefix: self.slug_prefix.as_deref().and_then(given),
            source_kind: self.source_kind.map(|kind| match kind {
                SourceKindFilter::Document => SourceKind::Document,
                SourceKindFilter::Attachment => SourceKind::Attachment,
            }),
        };
        if filter.source_kind == Some(SourceKind::Attachment)
            && (filter.source_id.is_some() || filter.slug_prefix.is_some())
        {
            return Err(McpError::invalid_params(
                "source_id and slug_prefix select pages: they cannot be combined with \
                 source_kind \"attachment\"",
                None,
            ));
        }
        Ok(filter)
    }
}

/// Results of a search that does not ask for a number.
pub(crate) const DEFAULT_SEARCH_LIMIT: usize = 5;

fn default_limit() -> usize {
    DEFAULT_SEARCH_LIMIT
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ReadDocumentParams {
    /// The document slug (e.g. "guides/deploy") or its lekton://docs/ URI.
    pub slug: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ReadDocumentSectionParams {
    /// The document slug (e.g. "guides/deploy") or its lekton://docs/ URI.
    pub slug: String,
    /// The `section_anchor` from get_document_outline or search_documents.
    /// Empty for the text before the first heading.
    pub section_anchor: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetPromptParams {
    /// The prompt slug (e.g. "prompts/code-review").
    pub prompt_slug: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchPromptsParams {
    /// Query string for prompt metadata search.
    pub query: String,
    /// Maximum number of results to return (default: 10, max: 50).
    #[serde(default = "default_prompt_limit")]
    pub limit: usize,
}

fn default_prompt_limit() -> usize {
    10
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchDocumentationFeedbackParams {
    /// Query string used to find similar open feedback items before creating a new one.
    pub query: String,
    /// Optional feedback type filter: "missing_info" or "improvement".
    #[serde(default)]
    pub kind: Option<String>,
    /// Optional status filter. Defaults to "open".
    #[serde(default)]
    pub status: Option<String>,
    /// Maximum number of results to return (default: 5, max: 20).
    #[serde(default = "default_limit")]
    pub limit: usize,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ReportMissingDocumentationParams {
    pub title: String,
    pub summary: String,
    pub user_goal: String,
    pub searched_resources: Vec<String>,
    pub search_queries_used: Vec<String>,
    pub missing_information: String,
    pub impact: String,
    #[serde(default)]
    pub suggested_target_resource: Option<String>,
    #[serde(default)]
    pub related_feedback_ids: Vec<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ProposeDocumentationImprovementParams {
    pub title: String,
    pub summary: String,
    pub target_resource_uri: String,
    pub problem_summary: String,
    pub proposal: String,
    pub supporting_resources: Vec<String>,
    pub expected_benefit: String,
    #[serde(default)]
    pub search_queries_used: Vec<String>,
    #[serde(default)]
    pub related_feedback_ids: Vec<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ListDocumentationFeedbackParams {
    /// Which items to return: `open` (default), `in_progress`, `in_review`, `resolved`, or `all`.
    #[serde(default)]
    pub status: Option<String>,
    /// Optional kind filter: `missing_info` or `improvement`.
    #[serde(default)]
    pub kind: Option<String>,
    /// Optional filter to items with a delivery to this source id.
    #[serde(default)]
    pub delivery_source_id: Option<String>,
    /// Maximum items to return (default: 20, max: 50).
    #[serde(default = "default_feedback_limit")]
    pub limit: u64,
    /// Zero-based page index (default: 0).
    #[serde(default)]
    pub page: u64,
}

fn default_feedback_limit() -> u64 {
    20
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct FeedbackIdParams {
    /// The documentation-feedback item.
    pub feedback_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CreateDeliveryParams {
    /// The claimed documentation-feedback item.
    pub feedback_id: String,
    /// The `source_id` of the repository the change lands in (see `list_sources`).
    pub source_id: String,
    /// Optional pull request URL, if the pull request already exists.
    #[serde(default)]
    pub pull_request_url: Option<String>,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct DeliveryPullRequestParams {
    /// The delivery id (`lkd_…`).
    pub delivery_id: String,
    /// The pull request URL (`https://…`).
    pub pull_request_url: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct DeliveryIdParams {
    /// The delivery id (`lkd_…`).
    pub delivery_id: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ReopenStaleClaimsParams {
    /// Reopen in-progress and in-review items claimed more than this many hours ago
    /// (abandoned deliveries). Default: 336 (14 days).
    #[serde(default = "default_stale_claim_hours")]
    pub older_than_hours: u64,
}

fn default_stale_claim_hours() -> u64 {
    336
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ListSchemasParams {
    /// Filter by schema type: "openapi", "asyncapi", or "jsonschema".
    #[serde(default)]
    pub schema_type: Option<String>,
    /// Filter by tag (exact match).
    #[serde(default)]
    pub tag: Option<String>,
    /// Filter by service owner (case-insensitive substring).
    #[serde(default)]
    pub service_owner: Option<String>,
    /// Maximum number of entries to return (default: 50, max: 200).
    #[serde(default = "default_list_page")]
    pub limit: usize,
    /// Number of entries to skip, for paging (default: 0).
    #[serde(default)]
    pub offset: usize,
}

/// Default/maximum page sizes for listing tools, bounding the MCP response
/// (and the LLM context it consumes) instead of serialising the whole registry.
fn default_list_page() -> usize {
    50
}
const MAX_LIST_PAGE: usize = 200;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetIndexParams {
    /// Maximum number of documents to return (default: 100, max: 500).
    #[serde(default = "default_index_page")]
    pub limit: usize,
    /// Number of documents to skip, for paging (default: 0).
    #[serde(default)]
    pub offset: usize,
}

fn default_index_page() -> usize {
    100
}
const MAX_INDEX_PAGE: usize = 500;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchSchemasParams {
    /// Words to find in schema names, tags and service owners.
    pub query: String,
    /// Maximum number of results to return (default: 10, max: 50).
    #[serde(default = "default_prompt_limit")]
    pub limit: usize,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetSchemaDetailParams {
    /// The schema name (e.g. "payment-service-api").
    pub name: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct GetSchemaContentParams {
    /// The schema name (e.g. "payment-service-api").
    pub name: String,
    /// The version string (e.g. "1.0.0").
    pub version: String,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct SearchSchemaOperationsParams {
    /// Words to find in the path, summary and method of an operation.
    pub query: String,
    /// Optional: restrict search to a specific schema name.
    #[serde(default)]
    pub schema_name: Option<String>,
    /// Maximum number of results to return (default: 10, max: 50).
    #[serde(default = "default_prompt_limit")]
    pub limit: usize,
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
struct StoredPromptBlob {
    slug: String,
    name: String,
    description: String,
    access_level: String,
    status: PromptStatus,
    owner: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    variables: Vec<PromptVariable>,
    #[serde(default)]
    publish_to_mcp: bool,
    #[serde(default)]
    default_primary: bool,
    #[serde(default)]
    context_cost: ContextCost,
    prompt_body: String,
}

const DOCS_URI_SCHEME: &str = "lekton://docs/";
const DOCS_RESOURCE_TEMPLATE: &str = "lekton://docs/{id}";

/// Maximum schema artifact size returned by `get_schema_content`, in bytes.
/// Schemas are arbitrary uploads; cap the response to avoid materialising a
/// huge object as a UTF-8 string.
const MAX_SCHEMA_CONTENT_BYTES: usize = 5 * 1024 * 1024;

/// Maximum length (chars) of a free-text documentation-feedback field, and the
/// maximum number of items in its resource/query/id arrays, so an MCP client
/// cannot persist an unbounded blob to the feedback store.
const MAX_FEEDBACK_FIELD_CHARS: usize = 4000;
const MAX_FEEDBACK_ITEMS: usize = 100;

/// Reject a free-text field longer than `max` characters.
fn ensure_field_len(name: &str, value: &str, max: usize) -> Result<(), String> {
    if value.chars().count() > max {
        return Err(format!(
            "{name} exceeds the maximum length of {max} characters"
        ));
    }
    Ok(())
}

/// Reject a list with more than `max` items.
fn ensure_items_len(name: &str, len: usize, max: usize) -> Result<(), String> {
    if len > max {
        return Err(format!("{name} exceeds the maximum of {max} items"));
    }
    Ok(())
}

/// Enforce the shared feedback field/array limits over a set of named fields.
fn validate_feedback_limits(
    text_fields: &[(&str, &str)],
    item_fields: &[(&str, usize)],
) -> Result<(), String> {
    for (name, value) in text_fields {
        ensure_field_len(name, value, MAX_FEEDBACK_FIELD_CHARS)?;
    }
    for (name, len) in item_fields {
        ensure_items_len(name, *len, MAX_FEEDBACK_ITEMS)?;
    }
    Ok(())
}

// ── Tool results ────────────────────────────────────────────────────────────

/// The structured form of a list (see [`json_result`]).
#[derive(schemars::JsonSchema)]
struct Results<T> {
    #[allow(dead_code)]
    results: Vec<T>,
}

fn output_schema<T: schemars::JsonSchema + 'static>() -> Arc<JsonObject> {
    rmcp::handler::server::tool::schema_for_output::<T>().expect("tool results are JSON objects")
}

/// One `search_documents` result.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[schemars(inline)]
struct DocumentHit {
    /// `document` for a page, `attachment` for a file that pages link.
    source_kind: &'static str,
    /// Title of the page, or name of the file.
    doc_title: String,
    /// Similarity to the query.
    score: f32,
    /// Relevance to the query, where a reranker decides the order.
    #[serde(skip_serializing_if = "Option::is_none")]
    rerank_score: Option<f32>,
    text: String,
    /// Pages only.
    #[serde(skip_serializing_if = "Option::is_none")]
    doc_slug: Option<String>,
    /// Pages only: the `lekton://docs/` URI of the whole page.
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resource_hint: Option<String>,
    /// Pages only: the headings above the passage.
    #[serde(skip_serializing_if = "Option::is_none")]
    section_path: Option<Vec<String>>,
    /// Pages only: the section, for `read_document_section`.
    #[serde(skip_serializing_if = "Option::is_none")]
    section_anchor: Option<String>,
    /// Files only.
    #[serde(skip_serializing_if = "Option::is_none")]
    attachment_key: Option<String>,
    /// Files with pages only.
    #[serde(skip_serializing_if = "Option::is_none")]
    source_page: Option<u32>,
    /// Files only: the `lekton://docs/` URIs of the pages that link the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    referenced_by: Option<Vec<String>>,
}

impl DocumentHit {
    fn new(hit: VectorSearchResult, linked_from: &HashMap<String, Vec<String>>) -> Self {
        let page = hit.source_kind == SourceKind::Document;
        let resource_uri = page.then(|| document_resource_uri(&hit.document_slug));
        let linking_pages = hit
            .attachment_key
            .as_ref()
            .and_then(|key| linked_from.get(key));
        Self {
            source_kind: hit.source_kind.as_str(),
            doc_title: hit.document_title,
            score: hit.score,
            rerank_score: hit.rerank_score,
            text: hit.chunk_text,
            referenced_by: (!page).then(|| linking_pages.cloned().unwrap_or_default()),
            doc_slug: page.then_some(hit.document_slug),
            resource_hint: resource_uri
                .as_ref()
                .map(|uri| format!("Resource available at {uri}")),
            resource_uri,
            section_path: page.then_some(hit.section_path),
            section_anchor: page.then_some(hit.section_anchor),
            attachment_key: hit.attachment_key.filter(|_| !page),
            source_page: hit.source_page.filter(|_| !page),
        }
    }
}

/// The result of `get_document_outline`.
#[derive(serde::Serialize, schemars::JsonSchema)]
struct DocumentOutline {
    doc_slug: String,
    /// Characters of the whole page.
    chars: usize,
    /// The headings, in page order.
    outline: Vec<OutlineEntry>,
}

/// A schema of the registry with the versions the caller can read.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[schemars(inline)]
struct SchemaEntry {
    name: String,
    schema_type: String,
    service_owner: String,
    tags: Vec<String>,
    latest_version: Option<String>,
    version_count: usize,
}

/// An API operation, or the use of an AsyncAPI channel.
#[derive(serde::Serialize, schemars::JsonSchema)]
#[schemars(inline)]
struct SchemaOperation {
    schema_name: String,
    schema_type: String,
    service_owner: String,
    version: String,
    /// HTTP method, or AsyncAPI action.
    method: String,
    /// Path, or channel name.
    path: String,
    summary: Option<String>,
}

// ── MCP Server ──────────────────────────────────────────────────────────────

/// The MCP server instance, created once per session.
#[derive(Clone)]
pub struct LektonMcpServer {
    document_repo: Arc<dyn DocumentRepository>,
    asset_repo: Arc<dyn AssetRepository>,
    schema_repo: Arc<dyn SchemaRepository>,
    prompt_repo: Arc<dyn PromptRepository>,
    user_prompt_preference_repo: Arc<dyn UserPromptPreferenceRepository>,
    documentation_feedback_repo: Arc<dyn DocumentationFeedbackRepository>,
    document_source_repo: Arc<dyn DocumentSourceRepository>,
    storage_client: Arc<dyn StorageClient>,
    permissions: PermissionGuard,
    audit_repo: Arc<dyn AuditRepository>,
    /// Present only when the RAG feature is enabled — the `search_documents`
    /// tool requires it and is hidden otherwise.
    retrieval: Option<Arc<RetrievalEngine>>,
    /// Resolved feature flags: control which tools are advertised and callable.
    features: FeatureFlags,
    #[allow(dead_code)]
    tool_router: ToolRouter<LektonMcpServer>,
}

impl LektonMcpServer {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        document_repo: Arc<dyn DocumentRepository>,
        asset_repo: Arc<dyn AssetRepository>,
        schema_repo: Arc<dyn SchemaRepository>,
        prompt_repo: Arc<dyn PromptRepository>,
        user_prompt_preference_repo: Arc<dyn UserPromptPreferenceRepository>,
        documentation_feedback_repo: Arc<dyn DocumentationFeedbackRepository>,
        document_source_repo: Arc<dyn DocumentSourceRepository>,
        storage_client: Arc<dyn StorageClient>,
        permissions: PermissionGuard,
        audit_repo: Arc<dyn AuditRepository>,
        retrieval: Option<Arc<RetrievalEngine>>,
        features: FeatureFlags,
    ) -> Self {
        Self {
            document_repo,
            asset_repo,
            schema_repo,
            prompt_repo,
            user_prompt_preference_repo,
            documentation_feedback_repo,
            document_source_repo,
            storage_client,
            permissions,
            audit_repo,
            retrieval,
            features,
            tool_router: Self::tool_router(),
        }
    }

    /// The `lekton://docs/` URIs of the pages the caller can read that link each
    /// attachment among `hits`, by attachment key.
    async fn attachment_documents(
        &self,
        user_ctx: &UserContext,
        hits: &[VectorSearchResult],
    ) -> Result<HashMap<String, Vec<String>>, AppError> {
        let keys: Vec<String> = hits
            .iter()
            .filter_map(|hit| hit.attachment_key.clone())
            .collect();
        if keys.is_empty() {
            return Ok(HashMap::new());
        }
        let assets = self.asset_repo.find_by_keys(&keys).await?;
        let slugs: Vec<String> = assets
            .iter()
            .flat_map(|asset| &asset.referenced_by)
            .map(|reference| reference.slug.clone())
            .collect();

        // A URI opens the latest release of a page, so a link that exists only
        // in another release does not count.
        let mut releases: HashMap<String, Vec<Document>> = HashMap::new();
        for doc in self.document_repo.find_by_slugs(&slugs).await? {
            releases.entry(doc.slug.clone()).or_default().push(doc);
        }
        let readable: HashSet<DocumentReference> = releases
            .into_values()
            .filter_map(|docs| {
                crate::db::repository::resolve_by_release(
                    docs,
                    &crate::versioning::ReleasePins::default(),
                )
            })
            .filter(|doc| !doc.is_archived && can_read_document(user_ctx, doc))
            .map(|doc| DocumentReference::new(doc.slug, doc.release))
            .collect();

        Ok(assets
            .into_iter()
            .map(|asset| {
                let uris = asset
                    .referenced_by
                    .iter()
                    .filter(|reference| readable.contains(reference))
                    .map(|reference| document_resource_uri(&reference.slug))
                    .collect();
                (asset.key, uris)
            })
            .collect())
    }

    /// Whether a tool is exposed, given the active feature flags. Tools whose
    /// feature is disabled are excluded from `list_tools` and rejected by
    /// `call_tool`. Document tools (`get_index`) are always available.
    fn tool_enabled(&self, name: &str) -> bool {
        match name {
            "search_documents" => self.features.rag && self.retrieval.is_some(),
            "list_schemas"
            | "search_schemas"
            | "get_schema_detail"
            | "get_schema_content"
            | "search_schema_operations" => self.features.schema_registry,
            "list_prompts" | "get_prompt" | "search_prompts" | "get_context_prompts" => {
                self.features.prompt_library
            }
            "search_documentation_feedback"
            | "report_missing_documentation"
            | "propose_documentation_improvement"
            | "list_documentation_feedback" => self.features.documentation_feedback,
            _ if feedback_write_action(name).is_some() => self.features.documentation_feedback,
            "list_sources" => self.features.sources,
            _ => true,
        }
    }
}

/// Metric label for a tool call. The name comes from the client, so anything
/// not registered collapses into `unknown` to keep Prometheus cardinality bounded.
fn mcp_tool_label(router: &ToolRouter<LektonMcpServer>, name: &str) -> String {
    if router.has_route(name) {
        name.to_string()
    } else {
        "unknown".to_string()
    }
}

/// Record call count, latency and response size of one MCP tool call.
/// Tool-level failures (`is_error`) count as errors like protocol errors.
fn record_mcp_tool_call(
    tool: String,
    result: &Result<CallToolResult, McpError>,
    elapsed: std::time::Duration,
) {
    let outcome = match result {
        Ok(r) if r.is_error != Some(true) => "ok",
        _ => "error",
    };
    metrics::counter!("lekton_mcp_tool_calls_total", "tool" => tool.clone(), "outcome" => outcome)
        .increment(1);
    metrics::histogram!("lekton_mcp_tool_duration_seconds", "tool" => tool.clone())
        .record(elapsed.as_secs_f64());
    if let Ok(r) = result {
        let bytes: usize = r
            .content
            .iter()
            .filter_map(|c| c.as_text())
            .map(|t| t.text.len())
            .sum();
        metrics::histogram!("lekton_mcp_tool_response_bytes", "tool" => tool).record(bytes as f64);
    }
}

/// Extract the [`UserContext`] from the MCP request context.
///
/// The PAT auth middleware inserts it into the HTTP request extensions,
/// which rmcp forwards as `axum::http::request::Parts`.
fn user_context(ctx: &RequestContext<RoleServer>) -> Result<UserContext, McpError> {
    ctx.extensions
        .get::<axum::http::request::Parts>()
        .and_then(|parts| parts.extensions.get::<UserContext>())
        .cloned()
        .ok_or_else(|| {
            McpError::internal_error("Missing user context — is PAT auth configured?", None)
        })
}

fn token_bound(ctx: &RequestContext<RoleServer>) -> Option<crate::auth::guard::TokenBound> {
    ctx.extensions
        .get::<axum::http::request::Parts>()
        .and_then(|p| p.extensions.get::<crate::auth::guard::TokenBound>())
        .cloned()
}

fn machine_admin(ctx: &RequestContext<RoleServer>) -> bool {
    ctx.extensions
        .get::<axum::http::request::Parts>()
        .is_some_and(|p| p.extensions.get::<super::auth::MachineAdmin>().is_some())
}

fn app_err(e: AppError) -> McpError {
    McpError::internal_error(format!("Internal error: {e}"), None)
}

fn document_resource_uri(slug: &str) -> String {
    format!("{DOCS_URI_SCHEME}{slug}")
}

fn slug_from_docs_uri(uri: &str) -> Result<&str, McpError> {
    let slug = uri.strip_prefix(DOCS_URI_SCHEME).ok_or_else(|| {
        McpError::invalid_params(format!("Unsupported resource URI '{uri}'"), None)
    })?;

    if slug.trim().is_empty() {
        return Err(McpError::invalid_params(
            format!("Resource URI '{uri}' does not contain a document id"),
            None,
        ));
    }

    Ok(slug)
}

/// The slug in a tool argument that may also be a `lekton://docs/` URI, such as
/// the ones document links are rewritten to, whose fragment is dropped.
fn slug_or_docs_uri(value: &str) -> Result<&str, McpError> {
    let value = value.split('#').next().unwrap_or_default().trim();
    if value.starts_with(DOCS_URI_SCHEME) {
        return slug_from_docs_uri(value);
    }
    if value.is_empty() {
        return Err(McpError::invalid_params("slug must not be empty", None));
    }
    Ok(value)
}

fn can_read_document(user_ctx: &UserContext, doc: &Document) -> bool {
    let (allowed_levels, include_draft) = user_ctx.document_visibility();
    crate::app::doc_is_accessible(
        &doc.access_level,
        doc.is_draft,
        allowed_levels.as_deref(),
        include_draft,
    )
}

fn can_read_prompt(user_ctx: &UserContext, prompt: &Prompt) -> bool {
    if user_ctx.user.is_admin {
        return true;
    }

    match prompt.status {
        PromptStatus::Draft => user_ctx.can_read_draft(&prompt.access_level),
        PromptStatus::Active | PromptStatus::Deprecated => user_ctx.can_read(&prompt.access_level),
    }
}

fn parse_feedback_kind(value: Option<&str>) -> Result<Option<DocumentationFeedbackKind>, McpError> {
    value
        .map(|raw| raw.parse::<DocumentationFeedbackKind>())
        .transpose()
        .map_err(|err| McpError::invalid_params(err, None))
}

fn parse_feedback_status(
    value: Option<&str>,
    default_open: bool,
) -> Result<Option<DocumentationFeedbackStatus>, McpError> {
    match value {
        Some(raw) => raw
            .parse::<DocumentationFeedbackStatus>()
            .map(Some)
            .map_err(|err| McpError::invalid_params(err, None)),
        None if default_open => Ok(Some(DocumentationFeedbackStatus::Open)),
        None => Ok(None),
    }
}

fn validate_docs_resource_uri(uri: &str) -> Result<(), McpError> {
    slug_from_docs_uri(uri).map(|_| ())
}

fn validate_docs_resource_uris(uris: &[String]) -> Result<(), McpError> {
    for uri in uris {
        validate_docs_resource_uri(uri)?;
    }
    Ok(())
}

fn can_read_schema_version(user_ctx: &UserContext, version: &SchemaVersion) -> bool {
    // Schema versions have no draft concept; treat them as always-published.
    let (allowed_levels, _) = user_ctx.document_visibility();
    crate::app::doc_is_accessible(
        &version.access_level,
        false,
        allowed_levels.as_deref(),
        true,
    )
}

fn schema_version_summary(v: &SchemaVersion) -> serde_json::Value {
    serde_json::json!({
        "version": v.version,
        "status": v.status,
        "access_level": v.access_level,
        "endpoints": v.endpoints.iter().map(|e| serde_json::json!({
            "method": e.method,
            "path": e.path,
            "summary": e.summary,
        })).collect::<Vec<_>>(),
    })
}

/// A bounded slice of a larger result set plus the metadata a client needs to
/// page through the rest.
struct Page<T> {
    items: Vec<T>,
    total: usize,
    offset: usize,
    limit: usize,
    has_more: bool,
}

/// Take a `limit`-sized window of `items` starting at `offset`.
fn paginate<T>(items: Vec<T>, offset: usize, limit: usize) -> Page<T> {
    let total = items.len();
    let items: Vec<T> = items.into_iter().skip(offset).take(limit).collect();
    let has_more = offset + items.len() < total;
    Page {
        items,
        total,
        offset,
        limit,
        has_more,
    }
}

/// A tool result as JSON text, which every client reads, and as structured
/// content, which must be an object: a list becomes its `results`.
fn json_result(value: &impl serde::Serialize) -> Result<CallToolResult, McpError> {
    let json_error =
        |e: serde_json::Error| McpError::internal_error(format!("JSON error: {e}"), None);
    let text = serde_json::to_string_pretty(value).map_err(json_error)?;
    let mut structured = serde_json::to_value(value).map_err(json_error)?;
    if structured.is_array() {
        structured = serde_json::json!({ "results": structured });
    }
    let mut result = CallToolResult::success(vec![Content::text(text)]);
    result.structured_content = Some(structured);
    Ok(result)
}

/// Wrap a page of JSON entries under `field` with a `pagination` object, so the
/// caller can tell the list was truncated and how to fetch the next window.
fn paginated_json<T: serde::Serialize>(field: &str, page: Page<T>) -> serde_json::Value {
    serde_json::json!({
        field: page.items,
        "pagination": {
            "total": page.total,
            "offset": page.offset,
            "limit": page.limit,
            "has_more": page.has_more,
        }
    })
}

fn schema_list_entry(schema: &Schema, visible_versions: &[&SchemaVersion]) -> SchemaEntry {
    let latest =
        crate::db::models::latest_schema_version_refs(visible_versions).map(|v| v.version.clone());

    SchemaEntry {
        name: schema.name.clone(),
        schema_type: schema.schema_type.clone(),
        service_owner: schema.service_owner.clone(),
        tags: schema.tags.clone(),
        latest_version: latest,
        version_count: visible_versions.len(),
    }
}

fn feedback_summary_entry(feedback: &DocumentationFeedback) -> serde_json::Value {
    serde_json::json!({
        "id": feedback.id,
        "kind": feedback.kind,
        "status": feedback.status,
        "title": feedback.title,
        "summary": feedback.summary,
        "related_resources": feedback.related_resources,
        "duplicate_of": feedback.duplicate_of,
        "related_feedback_ids": feedback.related_feedback_ids,
        "created_by": feedback.created_by,
        "created_at": feedback.created_at,
    })
}

fn delivery_entry(delivery: &FeedbackDelivery) -> serde_json::Value {
    serde_json::json!({
        "id": delivery.id,
        "source_id": delivery.source_id,
        "status": delivery.status.as_str(),
        "pull_request_url": delivery.pull_request_url,
        "completed_at": delivery.completion.as_ref().map(|c| c.completed_at.to_rfc3339()),
        "commit_trailer": format!("{DELIVERY_TRAILER}: {}", delivery.id),
    })
}

fn visible_deliveries(
    item: &DocumentationFeedback,
    access: &FeedbackAccess,
) -> Vec<serde_json::Value> {
    item.deliveries
        .iter()
        .filter(|delivery| access.allows(&Scope::Source(delivery.source_id.clone())))
        .map(delivery_entry)
        .collect()
}

fn feedback_workflow_entry(
    item: &DocumentationFeedback,
    access: &FeedbackAccess,
) -> serde_json::Value {
    serde_json::json!({
        "id": item.id,
        "status": item.status.as_str(),
        "claimed_by": item.claimed_by,
        "claimed_at": item.claimed_at.map(|d| d.to_rfc3339()),
        "deliveries": visible_deliveries(item, access),
    })
}

fn feedback_write_action(name: &str) -> Option<FeedbackAction> {
    match name {
        "claim_documentation_feedback" => Some(FeedbackAction::Claim),
        "create_documentation_delivery" => Some(FeedbackAction::AddDelivery),
        "attach_delivery_pull_request" => Some(FeedbackAction::LinkDelivery),
        "cancel_documentation_delivery" => Some(FeedbackAction::CancelDelivery),
        "submit_documentation_feedback_for_review" => Some(FeedbackAction::Submit),
        "reopen_stale_documentation_claims" => Some(FeedbackAction::ReopenStale),
        _ => None,
    }
}

enum FeedbackTarget<'a> {
    Item(&'a str),
    Delivery(&'a str),
}

struct FeedbackWriteError(Outcome, McpError);

impl From<AppError> for FeedbackWriteError {
    fn from(err: AppError) -> Self {
        let outcome = match &err {
            AppError::Forbidden(_) => Outcome::Denied,
            AppError::BadRequest(_) | AppError::NotFound(_) => Outcome::Rejected,
            AppError::Conflict(_) => Outcome::Conflict,
            _ => Outcome::Unknown,
        };
        Self(outcome, feedback_err(err))
    }
}

impl From<McpError> for FeedbackWriteError {
    fn from(err: McpError) -> Self {
        let outcome = if err.code == ErrorCode::INVALID_PARAMS {
            Outcome::Rejected
        } else {
            Outcome::Unknown
        };
        Self(outcome, err)
    }
}

async fn finish_feedback_write(
    audit: FeedbackAudit<'_>,
    result: Result<(serde_json::Value, Option<u64>), FeedbackWriteError>,
) -> Result<CallToolResult, McpError> {
    match result {
        Ok((entry, affected)) => {
            audit.finish(Outcome::Applied, affected).await;
            Ok(CallToolResult::success(vec![Content::text(
                entry.to_string(),
            )]))
        }
        Err(FeedbackWriteError(outcome, error)) => {
            audit.finish(outcome, None).await;
            Err(error)
        }
    }
}

fn feedback_err(err: AppError) -> McpError {
    match err {
        AppError::BadRequest(msg) | AppError::Forbidden(msg) | AppError::Conflict(msg) => {
            McpError::invalid_request(msg, None)
        }
        AppError::NotFound(msg) => McpError::invalid_params(msg, None),
        other => app_err(other),
    }
}

/// Shown as a link to administrators, so only web URLs are accepted.
fn pull_request_url(raw: &str) -> Result<String, McpError> {
    let valid = url::Url::parse(raw)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host());
    if valid {
        Ok(raw.to_string())
    } else {
        Err(McpError::invalid_params(
            "pull_request_url must be an http(s) URL",
            None,
        ))
    }
}

fn estimate_context_cost(prompts: &[&Prompt]) -> (&'static str, Vec<String>) {
    let total: u32 = prompts
        .iter()
        .map(|prompt| prompt.context_cost.weight() as u32)
        .sum();

    let estimated = if total >= 12 {
        "high"
    } else if total >= 6 {
        "medium"
    } else {
        "low"
    };

    let mut warnings = Vec::new();
    if total >= 12 {
        warnings.push(
            "Selected prompts add heavy context overhead; reduce favorites or hide some primary prompts".to_string(),
        );
    } else if total >= 8 {
        warnings.push("Selected prompts may add significant context overhead".to_string());
    }

    (estimated, warnings)
}

fn select_context_prompts(
    user_ctx: &UserContext,
    prompts: &[Prompt],
    preferences: &[crate::db::user_prompt_preference_repository::UserPromptPreference],
) -> Vec<(Prompt, &'static str)> {
    use std::collections::{BTreeMap, HashSet};

    let hidden: HashSet<String> = preferences
        .iter()
        .filter(|pref| pref.is_hidden)
        .map(|pref| pref.prompt_slug.clone())
        .collect();
    let favorites: HashSet<String> = preferences
        .iter()
        .filter(|pref| pref.is_favorite)
        .map(|pref| pref.prompt_slug.clone())
        .collect();

    let visible_prompts: Vec<&Prompt> = prompts
        .iter()
        .filter(|prompt| !prompt.is_archived)
        .filter(|prompt| prompt.publish_to_mcp)
        .filter(|prompt| can_read_prompt(user_ctx, prompt))
        .collect();

    let mut selected: BTreeMap<&str, (Prompt, &'static str)> = BTreeMap::new();

    for prompt in &visible_prompts {
        if prompt.default_primary && !hidden.contains(&prompt.slug) {
            selected.insert(prompt.slug.as_str(), ((*prompt).clone(), "default_primary"));
        }
    }

    for prompt in &visible_prompts {
        if favorites.contains(&prompt.slug) {
            selected.insert(prompt.slug.as_str(), ((*prompt).clone(), "favorite"));
        }
    }

    selected.into_values().collect()
}

#[tool_router]
impl LektonMcpServer {
    /// Lists all schemas visible to the authenticated user.
    #[tool(
        name = "list_schemas",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Returns all schema registry entries visible to the authenticated user. Each entry includes name, type, service owner, tags, available version count, and latest version (the newest stable one when there is one, so a newer beta does not replace it). Supports optional filtering by schema_type, tag, or service_owner."
    )]
    async fn list_schemas(
        &self,
        Parameters(params): Parameters<ListSchemasParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;

        let schemas = self.schema_repo.list_all().await.map_err(app_err)?;

        let entries: Vec<SchemaEntry> = schemas
            .iter()
            .filter_map(|schema| {
                if let Some(ref t) = params.schema_type {
                    if &schema.schema_type != t {
                        return None;
                    }
                }
                if let Some(ref owner) = params.service_owner {
                    if !schema
                        .service_owner
                        .to_lowercase()
                        .contains(&owner.to_lowercase())
                    {
                        return None;
                    }
                }
                if let Some(ref tag) = params.tag {
                    if !schema.tags.iter().any(|t| t == tag) {
                        return None;
                    }
                }

                let visible: Vec<&SchemaVersion> = schema
                    .versions
                    .iter()
                    .filter(|v| !v.is_archived && can_read_schema_version(&user_ctx, v))
                    .collect();

                if visible.is_empty() {
                    return None;
                }

                Some(schema_list_entry(schema, &visible))
            })
            .collect();

        let page = paginate(entries, params.offset, params.limit.clamp(1, MAX_LIST_PAGE));
        json_result(&paginated_json("schemas", page))
    }

    /// Searches schemas by name, service owner, or tag.
    #[tool(
        name = "search_schemas",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<Results<SchemaEntry>>(),
        description = "Searches the schema registry by the words of the query, in any order, in schema names, tags and service owners. Returns the schemas visible to the authenticated user, most relevant first."
    )]
    async fn search_schemas(
        &self,
        Parameters(params): Parameters<SearchSchemasParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let query = params.query.trim();
        if query.is_empty() {
            return Err(McpError::invalid_params("query cannot be empty", None));
        }
        let limit = params.limit.clamp(1, 50);

        let schemas = self.schema_repo.list_all().await.map_err(app_err)?;

        let words = QueryWords::new(query);
        let matches = schemas
            .iter()
            .filter_map(|schema| {
                let tags = schema.tags.join(" ");
                let relevance = words.relevance(&[
                    (&schema.name, 3),
                    (&tags, 2),
                    (&schema.service_owner, 1),
                ])?;
                let visible: Vec<&SchemaVersion> = schema
                    .versions
                    .iter()
                    .filter(|v| !v.is_archived && can_read_schema_version(&user_ctx, v))
                    .collect();
                if visible.is_empty() {
                    return None;
                }
                Some((relevance, schema_list_entry(schema, &visible)))
            })
            .collect();

        json_result(&most_relevant(matches, limit))
    }

    /// Returns detailed metadata for a single schema including all visible versions.
    #[tool(
        name = "get_schema_detail",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Returns full metadata for a schema by name, including all versions visible to the authenticated user with their status and access level. Use get_schema_content to fetch the actual schema file."
    )]
    async fn get_schema_detail(
        &self,
        Parameters(params): Parameters<GetSchemaDetailParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;

        let schema = self
            .schema_repo
            .find_by_name(&params.name)
            .await
            .map_err(app_err)?
            .ok_or_else(|| {
                McpError::invalid_params(format!("Schema '{}' not found", params.name), None)
            })?;

        let visible_versions: Vec<serde_json::Value> = schema
            .versions
            .iter()
            .filter(|v| !v.is_archived && can_read_schema_version(&user_ctx, v))
            .map(schema_version_summary)
            .collect();

        if visible_versions.is_empty() {
            return Err(McpError::invalid_params(
                format!("Schema '{}' not found", params.name),
                None,
            ));
        }

        let output = serde_json::json!({
            "name": schema.name,
            "schema_type": schema.schema_type,
            "service_owner": schema.service_owner,
            "tags": schema.tags,
            "versions": visible_versions,
        });

        json_result(&output)
    }

    /// Returns the raw content of a specific schema version.
    #[tool(
        name = "get_schema_content",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Fetches the raw OpenAPI/AsyncAPI/JSON Schema content for a specific schema version. Use get_schema_detail first to discover available versions."
    )]
    async fn get_schema_content(
        &self,
        Parameters(params): Parameters<GetSchemaContentParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;

        let schema = self
            .schema_repo
            .find_by_name(&params.name)
            .await
            .map_err(app_err)?
            .ok_or_else(|| {
                McpError::invalid_params(format!("Schema '{}' not found", params.name), None)
            })?;

        let version = schema
            .versions
            .iter()
            .find(|v| v.version == params.version)
            .ok_or_else(|| {
                McpError::invalid_params(
                    format!(
                        "Version '{}' not found for schema '{}'",
                        params.version, params.name
                    ),
                    None,
                )
            })?;

        if version.is_archived || !can_read_schema_version(&user_ctx, version) {
            return Err(McpError::invalid_params(
                format!(
                    "Version '{}' not found for schema '{}'",
                    params.version, params.name
                ),
                None,
            ));
        }

        let bytes = self
            .storage_client
            .get_object(&version.s3_key)
            .await
            .map_err(app_err)?
            .ok_or_else(|| {
                McpError::internal_error(
                    format!(
                        "Content not found for '{}'@'{}'",
                        params.name, params.version
                    ),
                    None,
                )
            })?;

        if bytes.len() > MAX_SCHEMA_CONTENT_BYTES {
            return Err(McpError::invalid_params(
                format!(
                    "Schema content for '{}'@'{}' is too large to return ({} bytes, max {})",
                    params.name,
                    params.version,
                    bytes.len(),
                    MAX_SCHEMA_CONTENT_BYTES
                ),
                None,
            ));
        }

        let content = String::from_utf8(bytes).map_err(|_| {
            McpError::invalid_params(
                format!(
                    "Schema content for '{}'@'{}' is not valid UTF-8 text",
                    params.name, params.version
                ),
                None,
            )
        })?;

        let mime = if version.s3_key.ends_with(".yaml") || version.s3_key.ends_with(".yml") {
            "application/yaml"
        } else {
            "application/json"
        };

        Ok(CallToolResult::success(vec![Content::text(format!(
            "# {name} @ {version}\nContent-Type: {mime}\n\n{content}",
            name = params.name,
            version = params.version,
        ))]))
    }

    /// Searches API operations across all schemas by path or summary.
    #[tool(
        name = "search_schema_operations",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<Results<SchemaOperation>>(),
        description = "Searches API operations (OpenAPI paths or AsyncAPI channels) across the schema registry by the words of the query, in any order, in path, summary and method (\"create payment\" finds POST /payments). Optionally restrict search to a specific schema. Returns schema name, version, method, path, and summary, most relevant first."
    )]
    async fn search_schema_operations(
        &self,
        Parameters(params): Parameters<SearchSchemaOperationsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let query = params.query.trim();
        if query.is_empty() {
            return Err(McpError::invalid_params("query cannot be empty", None));
        }
        let limit = params.limit.clamp(1, 50);

        let schemas = self.schema_repo.list_all().await.map_err(app_err)?;

        let words = QueryWords::new(query);
        let mut matches = vec![];
        for schema in &schemas {
            if let Some(ref name_filter) = params.schema_name {
                if &schema.name != name_filter {
                    continue;
                }
            }

            for version in schema
                .versions
                .iter()
                .filter(|v| !v.is_archived && can_read_schema_version(&user_ctx, v))
            {
                for endpoint in &version.endpoints {
                    let fields = [
                        (endpoint.path.as_str(), 4),
                        (endpoint.summary.as_deref().unwrap_or_default(), 2),
                        (&endpoint.method, 1),
                        (method_verbs(&endpoint.method), 1),
                    ];
                    let Some(relevance) = words.relevance(&fields) else {
                        continue;
                    };
                    let operation = SchemaOperation {
                        schema_name: schema.name.clone(),
                        schema_type: schema.schema_type.clone(),
                        service_owner: schema.service_owner.clone(),
                        version: version.version.clone(),
                        method: endpoint.method.clone(),
                        path: endpoint.path.clone(),
                        summary: endpoint.summary.clone(),
                    };
                    matches.push((relevance, operation));
                }
            }
        }

        json_result(&most_relevant(matches, limit))
    }

    /// Returns a whole document.
    #[tool(
        name = "read_document",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Returns the full text of a document, as reading its lekton://docs/ resource does. For a long document, get_document_outline and read_document_section use less context."
    )]
    async fn read_document(
        &self,
        Parameters(params): Parameters<ReadDocumentParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let text = self
            .read_visible_document(&user_ctx, slug_or_docs_uri(&params.slug)?)
            .await?;

        Ok(CallToolResult::success(vec![Content::text(text)]))
    }

    /// Returns the headings of a document.
    #[tool(
        name = "get_document_outline",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<DocumentOutline>(),
        description = "Returns the headings of a document in page order, each with its level, title, `section_anchor` and the characters that read_document_section returns for it."
    )]
    async fn get_document_outline(
        &self,
        Parameters(params): Parameters<ReadDocumentParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let slug = slug_or_docs_uri(&params.slug)?;
        let body = self.read_visible_document(&user_ctx, slug).await?;

        json_result(&DocumentOutline {
            doc_slug: slug.to_string(),
            chars: body.chars().count(),
            outline: Sections::parse(body).outline(),
        })
    }

    /// Returns one section of a document.
    #[tool(
        name = "read_document_section",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Returns one section of a document with its subsections, by the `section_anchor` of get_document_outline or search_documents. A level 1 heading is usually the page title: it gives only the text before the first level 2 heading. If several headings share the anchor, all their sections are returned."
    )]
    async fn read_document_section(
        &self,
        Parameters(params): Parameters<ReadDocumentSectionParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let slug = slug_or_docs_uri(&params.slug)?;
        let body = self.read_visible_document(&user_ctx, slug).await?;
        let anchor = params.section_anchor.trim_start_matches('#');
        let section = Sections::parse(body).section(anchor).ok_or_else(|| {
            McpError::invalid_params(
                format!(
                    "Section '{anchor}' not found in '{slug}'. \
                     get_document_outline lists its sections."
                ),
                None,
            )
        })?;

        Ok(CallToolResult::success(vec![Content::text(section)]))
    }

    /// Returns the document tree visible to the authenticated user.
    #[tool(
        name = "get_index",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Legacy helper that returns the tree of available documents with their slugs, titles, hierarchy, and lekton://docs/ resource URIs. Prefer list_resources for native MCP resource discovery."
    )]
    async fn get_index(
        &self,
        Parameters(params): Parameters<GetIndexParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let (levels, include_draft) = user_ctx.document_visibility();

        let docs = self
            .document_repo
            .list_by_access_levels(
                levels.as_deref(),
                include_draft,
                &crate::versioning::ReleasePins::default(),
            )
            .await
            .map_err(app_err)?;

        // Build a lightweight index: slug, title, parent, access_level, tags
        let entries: Vec<serde_json::Value> = docs
            .iter()
            .filter(|d| !d.is_archived)
            .map(|d| {
                serde_json::json!({
                    "slug": d.slug,
                    "title": d.title,
                    "resource_uri": document_resource_uri(&d.slug),
                    "parent_slug": d.parent_slug,
                    "access_level": d.access_level,
                    "tags": d.tags,
                    "is_draft": d.is_draft,
                })
            })
            .collect();

        let page = paginate(
            entries,
            params.offset,
            params.limit.clamp(1, MAX_INDEX_PAGE),
        );
        json_result(&paginated_json("documents", page))
    }

    /// Searches the documentation with the retrieval pipeline of the chat.
    #[tool(
        name = "search_documents",
        annotations(read_only_hint = true, open_world_hint = false),
        output_schema = output_schema::<Results<DocumentHit>>(),
        description = "Searches the documentation and returns the most relevant passages, best first. Use natural language or exact terms such as names, paths and error codes; `mode` \"lexical\" finds only passages with the exact words. A `document` passage names its section and has the lekton://docs/ `resource_uri` to read the whole page. An `attachment` passage comes from a file: it has the `attachment_key`, the page and, in `referenced_by`, the lekton://docs/ URIs of the pages that link the file."
    )]
    async fn search_documents(
        &self,
        Parameters(params): Parameters<SearchDocsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let Some(retrieval) = &self.retrieval else {
            return Err(McpError::invalid_params(
                "search_documents is unavailable: the RAG feature is disabled",
                None,
            ));
        };
        let query = params.query.trim().to_string();
        if query.is_empty() {
            return Err(McpError::invalid_params("query must not be empty", None));
        }

        let filter = params.filter()?;
        let mode = match params.mode {
            SearchMode::Hybrid => RetrievalMode::Full,
            SearchMode::Semantic => RetrievalMode::Semantic,
            SearchMode::Lexical => RetrievalMode::Lexical,
        };

        // No rewriting, analysis or HyDE: the caller is already an LLM that
        // can rephrase and split its own questions.
        let mut results = retrieval
            .search(
                &user_ctx,
                vec![query.clone()],
                vec![query],
                params.limit.clamp(1, 20),
                mode,
                &filter,
            )
            .await
            .map_err(|error| match error {
                AppError::BadRequest(message) => McpError::invalid_params(message, None),
                other => app_err(other),
            })?
            .post_rerank;
        if params.expand_to_section {
            results = retrieval
                .expand_to_sections(&user_ctx, results)
                .await
                .map_err(app_err)?;
        }

        // Vector search returns top-k even for off-topic queries, so a low
        // best score (not an empty list) is the signal for a documentation gap.
        // A narrowed search says nothing about the documentation as a whole.
        if mode != RetrievalMode::Lexical && filter == SearchFilter::default() {
            match results.iter().map(|r| r.score).reduce(f32::max) {
                Some(top) => metrics::histogram!("lekton_mcp_search_top_score").record(top as f64),
                None => metrics::counter!("lekton_mcp_search_zero_results_total").increment(1),
            }
        }

        let linked_from = self
            .attachment_documents(&user_ctx, &results)
            .await
            .map_err(app_err)?;
        let hits: Vec<DocumentHit> = results
            .into_iter()
            .map(|hit| DocumentHit::new(hit, &linked_from))
            .collect();

        json_result(&hits)
    }

    #[tool(
        name = "search_documentation_feedback",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Searches the documentation feedback registry for similar open missing-info reports or improvement proposals before creating a new one. Returns your own reports plus those you may read with `feedback.read`, globally or on their target source."
    )]
    async fn search_documentation_feedback(
        &self,
        Parameters(params): Parameters<SearchDocumentationFeedbackParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;

        let query = params.query.trim();
        if query.is_empty() {
            return Err(McpError::invalid_params(
                "query cannot be empty for search_documentation_feedback",
                None,
            ));
        }

        let kind = parse_feedback_kind(params.kind.as_deref())?;
        let status = parse_feedback_status(params.status.as_deref(), true)?;
        let limit = params.limit.clamp(1, 20);

        // Admins search every report; everyone else starts from their own.
        let created_by = if user_ctx.user.is_admin {
            None
        } else {
            Some(user_ctx.user.email.as_str())
        };

        let repo = &self.documentation_feedback_repo;
        let mut results = repo
            .search(query, kind, status, limit, created_by)
            .await
            .map_err(app_err)?;

        if !user_ctx.user.is_admin {
            let access = self
                .permissions
                .bounded_by(token_bound(&ctx))
                .feedback_access(&user_ctx.user, Permission::FeedbackRead)
                .await;
            match access {
                Ok(access) => {
                    let mut granted = self
                        .granted_feedback(
                            &access,
                            DocumentationFeedbackListParams {
                                query: Some(query.to_string()),
                                kind,
                                status,
                                per_page: limit as u64,
                                ..Default::default()
                            },
                        )
                        .await?
                        .items;
                    granted.retain(|item| results.iter().all(|own| own.id != item.id));
                    let visible = self
                        .visible_feedback_docs(&user_ctx, &access, &granted)
                        .await?;
                    for item in &mut granted {
                        item.related_resources.retain(|uri| {
                            slug_from_docs_uri(uri).is_ok_and(|slug| visible.contains_key(slug))
                        });
                        if matches!(access, FeedbackAccess::Sources(_)) {
                            item.duplicate_of = None;
                            item.related_feedback_ids.clear();
                        }
                    }
                    results.extend(granted);
                    results.sort_by_key(|item| std::cmp::Reverse(item.created_at));
                    results.truncate(limit);
                }
                Err(AppError::Forbidden(_)) => {}
                Err(err) => return Err(app_err(err)),
            }
        }

        json_result(
            &results
                .iter()
                .map(feedback_summary_entry)
                .collect::<Vec<_>>(),
        )
    }

    #[tool(
        name = "report_missing_documentation",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        ),
        description = "Creates a structured documentation-gap report when required guidance is missing after checking lekton://docs/ resources and search results."
    )]
    async fn report_missing_documentation(
        &self,
        Parameters(params): Parameters<ReportMissingDocumentationParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        validate_docs_resource_uris(&params.searched_resources)?;
        if let Some(target) = params.suggested_target_resource.as_deref() {
            validate_docs_resource_uri(target)?;
        }

        let feedback = DocumentationFeedback {
            id: uuid::Uuid::new_v4().to_string(),
            kind: DocumentationFeedbackKind::MissingInfo,
            status: DocumentationFeedbackStatus::Open,
            title: params.title.trim().to_string(),
            summary: params.summary.trim().to_string(),
            related_resources: params.searched_resources,
            search_queries: params.search_queries_used,
            created_by: user_ctx.user.email,
            created_at: chrono::Utc::now(),
            duplicate_of: None,
            resolution_note: None,
            related_feedback_ids: params.related_feedback_ids,
            user_goal: Some(params.user_goal.trim().to_string()),
            missing_information: Some(params.missing_information.trim().to_string()),
            impact: Some(params.impact.trim().to_string()),
            suggested_target_resource: params
                .suggested_target_resource
                .map(|value| value.trim().to_string()),
            target_resource_uri: None,
            problem_summary: None,
            proposal: None,
            supporting_resources: vec![],
            expected_benefit: None,
            revision: 0,
            claimed_by: None,
            claimed_at: None,
            deliveries: vec![],
        };

        if feedback.title.is_empty()
            || feedback.summary.is_empty()
            || feedback.user_goal.as_deref().unwrap_or("").is_empty()
            || feedback
                .missing_information
                .as_deref()
                .unwrap_or("")
                .is_empty()
            || feedback.impact.as_deref().unwrap_or("").is_empty()
        {
            return Err(McpError::invalid_params(
                "title, summary, user_goal, missing_information, and impact are required",
                None,
            ));
        }

        validate_feedback_limits(
            &[
                ("title", feedback.title.as_str()),
                ("summary", feedback.summary.as_str()),
                ("user_goal", feedback.user_goal.as_deref().unwrap_or("")),
                (
                    "missing_information",
                    feedback.missing_information.as_deref().unwrap_or(""),
                ),
                ("impact", feedback.impact.as_deref().unwrap_or("")),
            ],
            &[
                ("searched_resources", feedback.related_resources.len()),
                ("search_queries_used", feedback.search_queries.len()),
                ("related_feedback_ids", feedback.related_feedback_ids.len()),
            ],
        )
        .map_err(|m| McpError::invalid_params(m, None))?;

        self.documentation_feedback_repo
            .create(feedback.clone())
            .await
            .map_err(app_err)?;

        json_result(&serde_json::json!({
            "id": feedback.id,
            "kind": feedback.kind,
            "status": feedback.status,
            "created_at": feedback.created_at,
        }))
    }

    #[tool(
        name = "propose_documentation_improvement",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        ),
        description = "Creates a structured proposal to improve documentation discoverability or consolidate fragmented guidance."
    )]
    async fn propose_documentation_improvement(
        &self,
        Parameters(params): Parameters<ProposeDocumentationImprovementParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        validate_docs_resource_uri(&params.target_resource_uri)?;
        validate_docs_resource_uris(&params.supporting_resources)?;

        let feedback = DocumentationFeedback {
            id: uuid::Uuid::new_v4().to_string(),
            kind: DocumentationFeedbackKind::Improvement,
            status: DocumentationFeedbackStatus::Open,
            title: params.title.trim().to_string(),
            summary: params.summary.trim().to_string(),
            related_resources: vec![params.target_resource_uri.clone()],
            search_queries: params.search_queries_used,
            created_by: user_ctx.user.email,
            created_at: chrono::Utc::now(),
            duplicate_of: None,
            resolution_note: None,
            related_feedback_ids: params.related_feedback_ids,
            user_goal: None,
            missing_information: None,
            impact: None,
            suggested_target_resource: None,
            target_resource_uri: Some(params.target_resource_uri),
            problem_summary: Some(params.problem_summary.trim().to_string()),
            proposal: Some(params.proposal.trim().to_string()),
            supporting_resources: params.supporting_resources,
            expected_benefit: Some(params.expected_benefit.trim().to_string()),
            revision: 0,
            claimed_by: None,
            claimed_at: None,
            deliveries: vec![],
        };

        if feedback.title.is_empty()
            || feedback.summary.is_empty()
            || feedback.problem_summary.as_deref().unwrap_or("").is_empty()
            || feedback.proposal.as_deref().unwrap_or("").is_empty()
            || feedback
                .expected_benefit
                .as_deref()
                .unwrap_or("")
                .is_empty()
        {
            return Err(McpError::invalid_params(
                "title, summary, problem_summary, proposal, and expected_benefit are required",
                None,
            ));
        }

        validate_feedback_limits(
            &[
                ("title", feedback.title.as_str()),
                ("summary", feedback.summary.as_str()),
                (
                    "problem_summary",
                    feedback.problem_summary.as_deref().unwrap_or(""),
                ),
                ("proposal", feedback.proposal.as_deref().unwrap_or("")),
                (
                    "expected_benefit",
                    feedback.expected_benefit.as_deref().unwrap_or(""),
                ),
            ],
            &[
                ("search_queries_used", feedback.search_queries.len()),
                ("supporting_resources", feedback.supporting_resources.len()),
                ("related_feedback_ids", feedback.related_feedback_ids.len()),
            ],
        )
        .map_err(|m| McpError::invalid_params(m, None))?;

        self.documentation_feedback_repo
            .create(feedback.clone())
            .await
            .map_err(app_err)?;

        json_result(&serde_json::json!({
            "id": feedback.id,
            "kind": feedback.kind,
            "status": feedback.status,
            "created_at": feedback.created_at,
        }))
    }

    #[tool(
        name = "list_prompts",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Returns the visible prompt catalog with prompt slugs, names, descriptions, owners, publication flags, and context metadata."
    )]
    async fn list_prompts(
        &self,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let (levels, include_draft) = user_ctx.document_visibility();

        let prompts = self
            .prompt_repo
            .list_by_access_levels(levels.as_deref(), include_draft)
            .await
            .map_err(app_err)?;

        let entries: Vec<_> = prompts
            .iter()
            .filter(|prompt| can_read_prompt(&user_ctx, prompt))
            .map(prompt_catalog_entry)
            .collect();

        json_result(&entries)
    }

    #[tool(
        name = "get_prompt",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Retrieves a prompt by slug, including its body, variables, publication flags, and context metadata."
    )]
    async fn get_prompt(
        &self,
        Parameters(params): Parameters<GetPromptParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let prompt = self
            .prompt_repo
            .find_by_slug(&params.prompt_slug)
            .await
            .map_err(app_err)?
            .ok_or_else(|| {
                McpError::invalid_params(format!("Prompt '{}' not found", params.prompt_slug), None)
            })?;

        if prompt.is_archived || !can_read_prompt(&user_ctx, &prompt) {
            return Err(McpError::invalid_params(
                format!("Prompt '{}' not found", params.prompt_slug),
                None,
            ));
        }

        let blob = self.load_prompt_blob(&prompt).await?;
        let output = serde_json::json!({
            "slug": prompt.slug,
            "name": prompt.name,
            "description": prompt.description,
            "access_level": prompt.access_level,
            "status": prompt.status,
            "owner": prompt.owner,
            "tags": prompt.tags,
            "variables": blob.variables,
            "publish_to_mcp": prompt.publish_to_mcp,
            "default_primary": prompt.default_primary,
            "context_cost": prompt.context_cost,
            "prompt_body": blob.prompt_body,
        });

        json_result(&output)
    }

    #[tool(
        name = "search_prompts",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Searches prompt metadata by slug, name, description, tags, or owner. Returns only prompts visible to the authenticated user."
    )]
    async fn search_prompts(
        &self,
        Parameters(params): Parameters<SearchPromptsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let (levels, include_draft) = user_ctx.document_visibility();
        let limit = params.limit.clamp(1, 50);

        let prompts = self
            .prompt_repo
            .search_metadata(&params.query, levels.as_deref(), include_draft, limit)
            .await
            .map_err(app_err)?;

        let entries: Vec<_> = prompts
            .iter()
            .filter(|prompt| can_read_prompt(&user_ctx, prompt))
            .map(prompt_catalog_entry)
            .collect();

        json_result(&entries)
    }

    #[tool(
        name = "get_context_prompts",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Returns the published prompt set that should be included in the authenticated user's context, combining default primary prompts and user favorites."
    )]
    async fn get_context_prompts(
        &self,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let prompt_entries = self
            .build_context_prompt_entries(&user_ctx)
            .await
            .map_err(app_err)?;

        let prompt_refs: Vec<&Prompt> = prompt_entries.iter().map(|(prompt, _)| prompt).collect();
        let (estimated_cost, warnings) = estimate_context_cost(&prompt_refs);

        let output = serde_json::json!({
            "prompts": prompt_entries
                .into_iter()
                .map(|(prompt, reason)| serde_json::json!({
                    "slug": prompt.slug,
                    "name": prompt.name,
                    "reason": reason,
                    "context_cost": prompt.context_cost,
                }))
                .collect::<Vec<_>>(),
            "estimated_context_cost": estimated_cost,
            "warnings": warnings,
        });

        json_result(&output)
    }

    #[tool(
        name = "list_sources",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Lists the documentation import sources with their repository metadata (repo URL, mainline branch, maintainers) and per-source document counts. Requires sources.read globally or on the listed sources. Delegates see external contacts only."
    )]
    async fn list_sources(
        &self,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let (authority, access) = if machine_admin(&ctx) {
            (Authority::Administrator, SourceAccess::Global)
        } else {
            self.permissions
                .bounded_by(token_bound(&ctx))
                .source_access(&user_ctx.user, Permission::SourcesRead)
                .await
                .map_err(feedback_err)?
        };
        let sources = crate::server::sources::load_sources(
            self.document_repo.as_ref(),
            self.document_source_repo.as_ref(),
            authority,
            &access,
        )
        .await
        .map_err(app_err)?;

        json_result(&sources)
    }

    #[tool(
        name = "list_documentation_feedback",
        annotations(read_only_hint = true, open_world_hint = false),
        description = "Lists documentation feedback (missing-info reports and improvement proposals), by default the open queue. Each item carries resolved repository targets (repo URL, mainline branch, source file path) for the documents it references, so an agent knows exactly which repository and file to act on, plus its claimant and deliveries. Requires `feedback.read` globally or on the target source. Only authorized deliveries and visible document targets are returned."
    )]
    async fn list_documentation_feedback(
        &self,
        Parameters(params): Parameters<ListDocumentationFeedbackParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        use std::collections::{HashMap, HashSet};

        let user_ctx = user_context(&ctx)?;
        let access = self
            .permissions
            .bounded_by(token_bound(&ctx))
            .feedback_access(&user_ctx.user, Permission::FeedbackRead)
            .await
            .map_err(feedback_err)?;

        let status = match params.status.as_deref().map(str::trim) {
            None | Some("") => Some(DocumentationFeedbackStatus::Open),
            Some("all") => None,
            Some(other) => Some(
                other
                    .parse::<DocumentationFeedbackStatus>()
                    .map_err(|err| McpError::invalid_params(format!("{err}, or 'all'"), None))?,
            ),
        };
        let kind = parse_feedback_kind(params.kind.as_deref())?;
        let delivery_source_id = params
            .delivery_source_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if let Some(id) = &delivery_source_id {
            if !access.allows(&Scope::Source(id.clone())) {
                return Err(McpError::invalid_request(
                    "Requires feedback.read on the delivery source",
                    None,
                ));
            }
        }

        let params = DocumentationFeedbackListParams {
            query: None,
            kind,
            status,
            delivery_source_id,
            search_references: false,
            page: params.page,
            per_page: params.limit.clamp(1, 50),
        };
        let page = self.granted_feedback(&access, params).await?;

        // Build a source_id → metadata map once for repo resolution.
        let source_map: HashMap<String, DocumentSource> = self
            .document_source_repo
            .list(access.ids())
            .await
            .map_err(app_err)?
            .into_iter()
            .map(|s| (s.id.clone(), s))
            .collect();

        let admin = user_ctx.user.is_admin && matches!(access, FeedbackAccess::Global);
        let doc_map = self
            .visible_feedback_docs(&user_ctx, &access, &page.items)
            .await?;
        let visible_uri = |uri: &&String| {
            admin || slug_from_docs_uri(uri).is_ok_and(|slug| doc_map.contains_key(slug))
        };

        let items = page
            .items
            .iter()
            .map(|item| {
                let mut seen = HashSet::new();
                let mut targets = Vec::new();
                for uri in item
                    .related_resources
                    .iter()
                    .chain(item.target_resource_uri.iter())
                {
                    let Ok(slug) = slug_from_docs_uri(uri) else {
                        continue;
                    };
                    if !seen.insert(slug) {
                        continue;
                    }
                    let Some(doc) = doc_map.get(slug) else {
                        continue;
                    };
                    let source = doc.source_id.as_ref().and_then(|sid| source_map.get(sid));
                    targets.push(serde_json::json!({
                        "slug": doc.slug,
                        "source_path": doc.source_path,
                        "source_id": doc.source_id,
                        "repo_url": source.and_then(|s| s.repo_url.clone()),
                        "mainline_branch": source.and_then(|s| s.mainline_branch.clone()),
                    }));
                }
                serde_json::json!({
                    "id": item.id,
                    "kind": item.kind.as_str(),
                    "status": item.status.as_str(),
                    "title": item.title,
                    "summary": item.summary,
                    "created_by": item.created_by,
                    "created_at": item.created_at.to_rfc3339(),
                    "user_goal": item.user_goal,
                    "missing_information": item.missing_information,
                    "impact": item.impact,
                    "problem_summary": item.problem_summary,
                    "proposal": item.proposal,
                    "expected_benefit": item.expected_benefit,
                    "suggested_target_resource": item.suggested_target_resource.as_ref().filter(visible_uri),
                    "related_resources": item.related_resources.iter().filter(visible_uri).collect::<Vec<_>>(),
                    "targets": targets,
                    "claimed_by": item.claimed_by,
                    "deliveries": visible_deliveries(item, &access),
                })
            })
            .collect::<Vec<_>>();

        let output = serde_json::json!({
            "items": items,
            "total": page.total,
            "page": page.page,
            "per_page": page.per_page,
        });
        json_result(&output)
    }

    #[tool(
        name = "claim_documentation_feedback",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        ),
        description = "Take an open documentation-feedback item in charge before changing any repository: moves it to `in_progress` with you as the only claimant, so it leaves the open queue. Then call `create_documentation_delivery` once per repository you change, and `submit_documentation_feedback_for_review` when every pull request is open. Requires `feedback.claim` globally or on the source of the item's target document."
    )]
    async fn claim_documentation_feedback(
        &self,
        Parameters(params): Parameters<FeedbackIdParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        self.update_feedback(
            &ctx,
            &user_ctx,
            FeedbackAction::Claim,
            FeedbackTarget::Item(&params.feedback_id),
            |item, _, _| Ok(item.claim(&user_ctx.user.user_id, chrono::Utc::now())?),
        )
        .await
    }

    #[tool(
        name = "create_documentation_delivery",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        ),
        description = "Plan one change of a claimed documentation-feedback item in one repository. Returns a delivery id and the `Lekton-Delivery: lkd_…` commit trailer: put it on its own line in the commit message. When `lekton-sync` uploads that commit the delivery is completed. Only the claimant can call it. Requires `feedback.claim` globally or on both the target source and `source_id`."
    )]
    async fn create_documentation_delivery(
        &self,
        Parameters(params): Parameters<CreateDeliveryParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        self.update_feedback(
            &ctx,
            &user_ctx,
            FeedbackAction::AddDelivery,
            FeedbackTarget::Item(&params.feedback_id),
            |item, access, _| {
                let source_id = params.source_id.trim().to_owned();
                let scope = Scope::Source(source_id.clone());
                if !scope.is_well_formed() {
                    return Err(McpError::invalid_params("source_id is required", None).into());
                }
                if !access.allows(&scope) {
                    return Err(AppError::Forbidden(
                        "Requires feedback.claim on the delivery source".into(),
                    )
                    .into());
                }
                let pull_request_url = params
                    .pull_request_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                    .map(pull_request_url)
                    .transpose()?;
                item.add_delivery(
                    &user_ctx.user.user_id,
                    FeedbackDelivery {
                        id: format!("lkd_{}", uuid::Uuid::new_v4().simple()),
                        source_id,
                        status: DeliveryStatus::Pending,
                        pull_request_url,
                        created_by: user_ctx.user.user_id.clone(),
                        created_at: chrono::Utc::now(),
                        completion: None,
                    },
                )?;
                Ok(())
            },
        )
        .await
    }

    #[tool(
        name = "attach_delivery_pull_request",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        ),
        description = "Record the pull request URL of a pending delivery, for reviewers and audit. Only the claimant can call it."
    )]
    async fn attach_delivery_pull_request(
        &self,
        Parameters(params): Parameters<DeliveryPullRequestParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let delivery_id = params.delivery_id.trim();
        self.update_feedback(
            &ctx,
            &user_ctx,
            FeedbackAction::LinkDelivery,
            FeedbackTarget::Delivery(delivery_id),
            |item, _, _| {
                let url = pull_request_url(params.pull_request_url.trim())?;
                item.attach_pull_request(&user_ctx.user.user_id, delivery_id, &url)?;
                Ok(())
            },
        )
        .await
    }

    #[tool(
        name = "cancel_documentation_delivery",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = false
        ),
        description = "Cancel a pending delivery whose pull request was declined or abandoned. The claimant or an administrator can call it. An item in review is resolved when its remaining deliveries are completed, and goes back to `in_progress` when none remains."
    )]
    async fn cancel_documentation_delivery(
        &self,
        Parameters(params): Parameters<DeliveryIdParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let delivery_id = params.delivery_id.trim();
        self.update_feedback(
            &ctx,
            &user_ctx,
            FeedbackAction::CancelDelivery,
            FeedbackTarget::Delivery(delivery_id),
            |item, _, admin| {
                Ok(item.cancel_delivery(&user_ctx.user.user_id, admin, delivery_id)?)
            },
        )
        .await
    }

    #[tool(
        name = "submit_documentation_feedback_for_review",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        ),
        description = "Declare that every delivery of a claimed documentation-feedback item is planned: moves it to `in_review`. It is resolved once every delivery that is not cancelled is completed. Needs at least one delivery. Only the claimant can call it."
    )]
    async fn submit_documentation_feedback_for_review(
        &self,
        Parameters(params): Parameters<FeedbackIdParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        self.update_feedback(
            &ctx,
            &user_ctx,
            FeedbackAction::Submit,
            FeedbackTarget::Item(&params.feedback_id),
            |item, _, _| Ok(item.submit_for_review(&user_ctx.user.user_id)?),
        )
        .await
    }

    #[tool(
        name = "reopen_stale_documentation_claims",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            open_world_hint = false
        ),
        description = "Reopen documentation-feedback items claimed (in_progress or in_review) longer than the given number of hours without being resolved — abandoned deliveries. Clears the claim and cancels pending deliveries so the item returns to the open queue. Requires `feedback.reopen` globally or on the target and every pending delivery source."
    )]
    async fn reopen_stale_documentation_claims(
        &self,
        Parameters(params): Parameters<ReopenStaleClaimsParams>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let user_ctx = user_context(&ctx)?;
        let audit = FeedbackAudit::new(
            self.audit_repo.as_ref(),
            &user_ctx.user.user_id,
            "mcp",
            FeedbackAction::ReopenStale,
        );
        let result = async {
            let access = if machine_admin(&ctx) {
                FeedbackAccess::Global
            } else {
                self.permissions
                    .bounded_by(token_bound(&ctx))
                    .feedback_access(&user_ctx.user, Permission::FeedbackReopen)
                    .await?
            };
            let hours = params.older_than_hours.clamp(1, 24 * 365) as i64;
            let cutoff = chrono::Utc::now() - chrono::Duration::hours(hours);
            let repo = &self.documentation_feedback_repo;
            audit.request().await.map_err(app_err)?;
            let reopened = match access {
                FeedbackAccess::Global => repo.reopen_stale_claims(cutoff).await?,
                FeedbackAccess::Sources(sources) => {
                    repo.reopen_stale_claims_scoped(cutoff, &sources).await?
                }
            };
            Ok((
                serde_json::json!({
                    "reopened": reopened,
                    "older_than_hours": hours,
                    "cutoff": cutoff.to_rfc3339(),
                }),
                Some(reopened),
            ))
        }
        .await;
        finish_feedback_write(audit, result).await
    }
}

impl LektonMcpServer {
    async fn granted_feedback(
        &self,
        access: &FeedbackAccess,
        params: DocumentationFeedbackListParams,
    ) -> Result<DocumentationFeedbackPage, McpError> {
        let repo = &self.documentation_feedback_repo;
        match access {
            FeedbackAccess::Global => repo.list(params).await,
            FeedbackAccess::Sources(sources) => repo.list_scoped(params, sources).await,
        }
        .map_err(app_err)
    }

    /// Latest documents referenced by `items` that the caller may see, by slug.
    /// Feedback grants do not grant access to document metadata.
    async fn visible_feedback_docs(
        &self,
        user_ctx: &UserContext,
        access: &FeedbackAccess,
        items: &[DocumentationFeedback],
    ) -> Result<std::collections::HashMap<String, Document>, McpError> {
        // Resolve every referenced doc slug in a single batch.
        let mut all_slugs: Vec<String> = Vec::new();
        for item in items {
            for uri in item
                .related_resources
                .iter()
                .chain(item.target_resource_uri.iter())
                .chain(item.suggested_target_resource.iter())
            {
                if let Ok(slug) = slug_from_docs_uri(uri) {
                    all_slugs.push(slug.to_string());
                }
            }
        }
        all_slugs.sort();
        all_slugs.dedup();
        // The batch includes every release, even archived and non-latest copies.
        let mut docs = self
            .document_repo
            .find_by_slugs(&all_slugs)
            .await
            .map_err(app_err)?;
        let admin = user_ctx.user.is_admin && matches!(access, FeedbackAccess::Global);
        docs.sort_unstable_by(|a, b| a.slug.cmp(&b.slug));
        let mut doc_map = std::collections::HashMap::new();
        for versions in docs.chunk_by(|a, b| a.slug == b.slug) {
            let Some(doc) = versions.iter().find(|doc| doc.is_latest) else {
                continue;
            };
            if !admin && (doc.is_archived || !can_read_document(user_ctx, doc)) {
                continue;
            }
            if let FeedbackAccess::Sources(sources) = access {
                if !doc
                    .source_id
                    .as_ref()
                    .is_some_and(|id| sources.contains(id))
                    || versions
                        .iter()
                        .any(|other| other.source_id != doc.source_id)
                {
                    continue;
                }
            }
            doc_map.insert(doc.slug.clone(), doc.clone());
        }
        Ok(doc_map)
    }

    /// Recheck the current target even for delivery IDs. A claim can outlive
    /// either the original source assignment or the claimant's grants.
    async fn update_feedback(
        &self,
        ctx: &RequestContext<RoleServer>,
        user_ctx: &UserContext,
        action: FeedbackAction,
        target: FeedbackTarget<'_>,
        update: impl FnOnce(
                &mut DocumentationFeedback,
                &FeedbackAccess,
                bool,
            ) -> Result<(), FeedbackWriteError>
            + Send,
    ) -> Result<CallToolResult, McpError> {
        let user = &user_ctx.user;
        let mut audit = FeedbackAudit::new(self.audit_repo.as_ref(), &user.user_id, "mcp", action);
        let permissions = self.permissions.bounded_by(token_bound(ctx));
        let result = async {
            let access = permissions
                .feedback_access(user, Permission::FeedbackClaim)
                .await?;
            let repo = &self.documentation_feedback_repo;
            let mut item = match target {
                FeedbackTarget::Item(id) => repo.find_by_id(id.trim()).await?,
                FeedbackTarget::Delivery(id) => repo.find_by_delivery_id(id).await?,
            }
            .ok_or_else(|| match access {
                FeedbackAccess::Global => {
                    AppError::NotFound("Documentation feedback not found".into())
                }
                FeedbackAccess::Sources(_) => {
                    AppError::Forbidden("Requires feedback.claim on the target source".into())
                }
            })?;
            audit.target(&item.id);
            let scope = feedback_scope(self.document_repo.as_ref(), &item).await?;
            if !access.allows(&scope) {
                return Err(AppError::Forbidden(
                    "Requires feedback.claim on the target source".into(),
                )
                .into());
            }
            if let FeedbackTarget::Delivery(id) = target {
                let delivery = item
                    .deliveries
                    .iter()
                    .find(|d| d.id == id)
                    .ok_or_else(|| AppError::NotFound("Delivery not found".into()))?;
                audit.delivery(&delivery.id);
                if !access.allows(&Scope::Source(delivery.source_id.clone())) {
                    return Err(AppError::Forbidden(
                        "Requires feedback.claim on the delivery source".into(),
                    )
                    .into());
                }
            }

            // Global delegates still have to be the claimant to cancel.
            let admin = action == FeedbackAction::CancelDelivery
                && user.is_admin
                && permissions
                    .require(user, Permission::FeedbackClaim, &scope)
                    .await?
                    == Authority::Administrator;
            update(&mut item, &access, admin)?;
            if action == FeedbackAction::AddDelivery {
                if let Some(delivery) = item.deliveries.last() {
                    audit.delivery(&delivery.id);
                }
            }
            let entry = feedback_workflow_entry(&item, &access);
            audit.request().await.map_err(app_err)?;
            if !repo.save_if_unchanged(item).await? {
                return Err(AppError::Conflict(
                    "The feedback item changed in the meantime; retry".into(),
                )
                .into());
            }
            Ok((entry, None))
        }
        .await;
        finish_feedback_write(audit, result).await
    }

    /// The body of a document the caller can read, with its links rewritten to
    /// `lekton://docs/` URIs. One they cannot read is reported as not found.
    async fn read_visible_document(
        &self,
        user_ctx: &UserContext,
        slug: &str,
    ) -> Result<String, McpError> {
        let not_found = || {
            McpError::invalid_params(
                format!(
                    "Document resource '{}' not found",
                    document_resource_uri(slug)
                ),
                None,
            )
        };
        // MCP reads follow `latest`; a release-scoped parameter is the natural
        // extension once version-aware retrieval lands.
        let doc = crate::db::repository::resolve_by_release(
            self.document_repo
                .find_all_by_slug(slug)
                .await
                .map_err(app_err)?,
            &crate::versioning::ReleasePins::default(),
        )
        .ok_or_else(not_found)?;

        if doc.is_archived || !can_read_document(user_ctx, &doc) {
            return Err(not_found());
        }

        let raw_markdown = self.load_document_markdown(&doc).await?;

        let Some(ref source_id) = doc.source_id else {
            return Ok(raw_markdown);
        };
        use crate::rendering::link_transform::{
            build_siblings_map, rewrite_links_in_markdown, LinkContext, TransformTarget,
        };
        let siblings_docs = self
            .document_repo
            .find_all_by_source_id(source_id)
            .await
            .map_err(app_err)?;
        let siblings = build_siblings_map(&siblings_docs);
        let ctx = LinkContext {
            source_path: doc.source_path.as_deref(),
            siblings: &siblings,
        };
        Ok(rewrite_links_in_markdown(
            &raw_markdown,
            &ctx,
            TransformTarget::Mcp,
        ))
    }

    async fn load_document_markdown(&self, doc: &Document) -> Result<String, McpError> {
        let content_bytes = self
            .storage_client
            .get_object(&doc.s3_key)
            .await
            .map_err(app_err)?
            .ok_or_else(|| {
                McpError::internal_error(format!("Content not found for '{}'", doc.slug), None)
            })?;

        String::from_utf8(content_bytes)
            .map_err(|e| McpError::internal_error(format!("Invalid UTF-8 content: {e}"), None))
    }

    async fn load_prompt_blob(&self, prompt: &Prompt) -> Result<StoredPromptBlob, McpError> {
        let content_bytes = self
            .storage_client
            .get_object(&prompt.s3_key)
            .await
            .map_err(app_err)?
            .ok_or_else(|| {
                McpError::internal_error(
                    format!("Prompt content not found for '{}'", prompt.slug),
                    None,
                )
            })?;

        serde_saphyr::from_slice(&content_bytes)
            .map_err(|e| McpError::internal_error(format!("Invalid prompt YAML: {e}"), None))
    }

    async fn build_context_prompt_entries(
        &self,
        user_ctx: &UserContext,
    ) -> Result<Vec<(Prompt, &'static str)>, AppError> {
        let (levels, include_draft) = user_ctx.document_visibility();
        let prompts = self
            .prompt_repo
            .list_by_access_levels(levels.as_deref(), include_draft)
            .await?;
        let preferences = self
            .user_prompt_preference_repo
            .list_by_user_id(&user_ctx.user.user_id)
            .await?;

        Ok(select_context_prompts(user_ctx, &prompts, &preferences))
    }
}

fn prompt_catalog_entry(prompt: &Prompt) -> serde_json::Value {
    serde_json::json!({
        "slug": prompt.slug,
        "name": prompt.name,
        "description": prompt.description,
        "access_level": prompt.access_level,
        "status": prompt.status,
        "owner": prompt.owner,
        "tags": prompt.tags,
        "publish_to_mcp": prompt.publish_to_mcp,
        "default_primary": prompt.default_primary,
        "context_cost": prompt.context_cost,
    })
}

fn prompt_mcp_name(prompt: &Prompt) -> String {
    prompt.slug.clone()
}

fn prompt_mcp_arguments(variables: &[PromptVariable]) -> Option<Vec<PromptArgument>> {
    if variables.is_empty() {
        return None;
    }

    Some(
        variables
            .iter()
            .map(|variable| {
                PromptArgument::new(variable.name.clone())
                    .with_description(variable.description.clone())
                    .with_required(variable.required)
            })
            .collect(),
    )
}

fn prompt_mcp_entry(prompt: &Prompt) -> rmcp::model::Prompt {
    rmcp::model::Prompt::new(
        prompt_mcp_name(prompt),
        Some(prompt.description.clone()),
        prompt_mcp_arguments(&prompt.variables),
    )
    .with_title(prompt.name.clone())
}

fn render_prompt_body(
    prompt_body: &str,
    arguments: Option<&serde_json::Map<String, serde_json::Value>>,
) -> String {
    let Some(arguments) = arguments else {
        return prompt_body.to_string();
    };

    let mut rendered = prompt_body.to_string();
    for (name, value) in arguments {
        let replacement = match value {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        rendered = rendered.replace(&format!("{{{{{name}}}}}"), &replacement);
        rendered = rendered.replace(&format!("{{{{ {name} }}}}"), &replacement);
    }

    rendered
}

fn prompt_mcp_result(
    prompt: &Prompt,
    prompt_body: &str,
    arguments: Option<&serde_json::Map<String, serde_json::Value>>,
    reason: &str,
) -> GetPromptResult {
    let rendered_body = render_prompt_body(prompt_body, arguments);
    GetPromptResult::new(vec![PromptMessage::new_text(
        PromptMessageRole::User,
        rendered_body,
    )])
    .with_description(format!(
        "{} [reason: {reason}, context_cost: {:?}]",
        prompt.description, prompt.context_cost
    ))
}

// NOTE: `#[tool_handler]` is intentionally not used here. We implement
// `list_tools`/`call_tool` manually so the advertised + callable tool set
// reflects the active feature flags (see `tool_enabled`).
impl ServerHandler for LektonMcpServer {
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let tools = self
            .tool_router
            .list_all()
            .into_iter()
            .filter(|t| self.tool_enabled(&t.name))
            .collect();
        Ok(ListToolsResult {
            tools,
            ..Default::default()
        })
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, McpError> {
        let tool = mcp_tool_label(&self.tool_router, &request.name);
        let start = std::time::Instant::now();
        let result: Result<CallToolResult, McpError> = async {
            if !self.tool_enabled(&request.name) {
                return Err(McpError::invalid_params(
                    format!(
                        "Tool '{}' is unavailable: its feature is disabled",
                        request.name
                    ),
                    None,
                ));
            }
            // rmcp returns an error *result* for malformed arguments without
            // invoking the typed handler. Handler failures use Err and already
            // have an audit outcome.
            let write = match feedback_write_action(&request.name) {
                Some(action) => Some((action, user_context(&context)?.user.user_id)),
                None => None,
            };
            let ctx = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
            let result = self.tool_router.call(ctx).await?;
            if let Some((action, actor)) = write {
                if result.is_error == Some(true) {
                    FeedbackAudit::new(self.audit_repo.as_ref(), &actor, "mcp", action)
                        .finish(Outcome::Rejected, None)
                        .await;
                }
            }
            Ok(result)
        }
        .await;
        record_mcp_tool_call(tool, &result, start.elapsed());
        result
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResult, McpError> {
        if !self.features.prompt_library {
            return Err(McpError::invalid_params("Prompt library is disabled", None));
        }
        let user_ctx = user_context(&context)?;
        let prompt_entries = self
            .build_context_prompt_entries(&user_ctx)
            .await
            .map_err(app_err)?;

        let (prompt, reason) = prompt_entries
            .into_iter()
            .find(|(prompt, _)| prompt_mcp_name(prompt) == request.name)
            .ok_or_else(|| {
                McpError::invalid_params(format!("Prompt '{}' not found", request.name), None)
            })?;

        let blob = self.load_prompt_blob(&prompt).await?;
        Ok(prompt_mcp_result(
            &prompt,
            &blob.prompt_body,
            request.arguments.as_ref(),
            reason,
        ))
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        if !self.features.prompt_library {
            return Ok(ListPromptsResult {
                prompts: vec![],
                meta: None,
                next_cursor: None,
            });
        }
        let user_ctx = user_context(&context)?;
        let prompt_entries = self
            .build_context_prompt_entries(&user_ctx)
            .await
            .map_err(app_err)?;

        Ok(ListPromptsResult {
            prompts: prompt_entries
                .into_iter()
                .map(|(prompt, _)| prompt_mcp_entry(&prompt))
                .collect(),
            meta: None,
            next_cursor: None,
        })
    }

    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let user_ctx = user_context(&context)?;
        // The cursor is the offset of the next page: the list has a fixed order.
        let offset = match request.and_then(|request| request.cursor) {
            None => 0,
            Some(cursor) => cursor
                .parse()
                .map_err(|_| McpError::invalid_params("Invalid cursor", None))?,
        };
        let (levels, include_draft) = user_ctx.document_visibility();

        let docs = self
            .document_repo
            .list_by_access_levels(
                levels.as_deref(),
                include_draft,
                &crate::versioning::ReleasePins::default(),
            )
            .await
            .map_err(app_err)?;

        let docs = docs.into_iter().filter(|doc| !doc.is_archived).collect();
        let page = paginate(docs, offset, MAX_INDEX_PAGE);
        let next_cursor = page
            .has_more
            .then(|| (offset + page.items.len()).to_string());
        let resources = page
            .items
            .into_iter()
            .map(|doc| {
                let description = doc.summary.clone().unwrap_or_else(|| {
                    format!(
                        "Markdown documentation for '{}' (access: {}, tags: {}).",
                        doc.slug,
                        doc.access_level,
                        if doc.tags.is_empty() {
                            "none".to_string()
                        } else {
                            doc.tags.join(", ")
                        }
                    )
                });
                RawResource::new(document_resource_uri(&doc.slug), doc.slug.clone())
                    .with_title(doc.title.clone())
                    .with_description(description)
                    .with_mime_type("text/markdown")
                    .no_annotation()
            })
            .collect();

        Ok(ListResourcesResult {
            resources,
            meta: None,
            next_cursor,
        })
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        Ok(ListResourceTemplatesResult {
            resource_templates: vec![RawResourceTemplate::new(
                DOCS_RESOURCE_TEMPLATE,
                "documentation-document",
            )
            .with_title("Documentation Resource by Slug")
            .with_description(
                "Use this template to read a specific documentation page once you know its slug/id from list_resources or search_documents. Example: lekton://docs/hr/ferie",
            )
            .with_mime_type("text/markdown")
            .no_annotation()],
            meta: None,
            next_cursor: None,
        })
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, McpError> {
        let user_ctx = user_context(&context)?;
        let slug = slug_from_docs_uri(&request.uri)?;

        let markdown = self.read_visible_document(&user_ctx, slug).await?;

        metrics::counter!("lekton_mcp_resource_reads_total").increment(1);
        metrics::histogram!("lekton_mcp_resource_response_bytes").record(markdown.len() as f64);

        Ok(ReadResourceResult::new(vec![ResourceContents::text(
            markdown,
            request.uri,
        )
        .with_mime_type("text/markdown")]))
    }

    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_prompts()
                .enable_resources()
                .build(),
        )
        .with_server_info(Implementation::new("lekton-mcp", env!("CARGO_PKG_VERSION")))
        .with_protocol_version(ProtocolVersion::V_2025_03_26)
        .with_instructions(
            "Lekton documentation server. Available tools:\n\
             - get_index: Legacy document-tree helper with lekton://docs/ URIs\n\
             - search_documents: Search documentation passages by meaning and exact terms\n\
             - get_document_outline: List the headings of a document\n\
             - read_document_section: Read one section of a document\n\
             - read_document: Read a whole document\n\
             - search_documentation_feedback: Search existing feedback before opening a new report\n\
             - report_missing_documentation: Report a documentation gap after verifying lekton://docs/ resources and search results\n\
             - propose_documentation_improvement: Suggest a concrete improvement to existing documentation\n\
             - list_prompts: Browse the prompt catalog\n\
             - get_prompt: Read a specific prompt\n\
             - search_prompts: Search prompt metadata\n\
             - get_context_prompts: Return the prompt set selected for the current user context\n\
             Full documentation is exposed as read-only MCP resources under lekton://docs/...\n\
             Prefer list_resources to discover available documents, read_resource (or read_document) to load the raw markdown, and search_documents to find the right lekton://docs/ URI.\n\
             Before creating documentation feedback, first use search_documentation_feedback to reduce duplicate reports.\n\
             Native MCP prompts are also exposed for the effective user context prompt set.\n\
             Schema registry tools:\n\
             - list_schemas: Browse the schema registry with optional filters (type, tag, service_owner)\n\
             - search_schemas: Search schemas by name, service owner, or tag\n\
             - get_schema_detail: Get full metadata, versions, and indexed endpoints for a schema\n\
             - get_schema_content: Fetch raw OpenAPI/AsyncAPI/JSON Schema content for a specific version\n\
             - search_schema_operations: Search API operations by path or summary across all schemas"
                .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    use crate::auth::models::AuthenticatedUser;
    use crate::db::user_prompt_preference_repository::UserPromptPreference;

    #[test]
    fn feedback_audit_distinguishes_denial_validation_conflict_and_storage_failure() {
        for (error, expected) in [
            (AppError::Forbidden("scope".into()), Outcome::Denied),
            (AppError::BadRequest("state".into()), Outcome::Rejected),
            (AppError::NotFound("delivery".into()), Outcome::Rejected),
            (AppError::Conflict("revision".into()), Outcome::Conflict),
            (AppError::Database("save".into()), Outcome::Unknown),
        ] {
            assert_eq!(FeedbackWriteError::from(error).0, expected);
        }
    }

    #[test]
    fn every_tool_says_whether_it_changes_anything() {
        for tool in LektonMcpServer::tool_router().list_all() {
            let annotations = tool.annotations.expect("annotations");
            let writes = feedback_write_action(&tool.name).is_some()
                || matches!(
                    &*tool.name,
                    "report_missing_documentation" | "propose_documentation_improvement"
                );
            assert_eq!(annotations.read_only_hint, Some(!writes), "{}", tool.name);
            assert_eq!(annotations.open_world_hint, Some(false), "{}", tool.name);
            assert_eq!(
                annotations.destructive_hint,
                writes.then_some(tool.name == "cancel_documentation_delivery"),
                "{}",
                tool.name
            );
        }
    }

    #[test]
    fn json_results_are_structured_as_objects() {
        let list = json_result(&["a", "b"]).unwrap();
        assert_eq!(
            list.structured_content,
            Some(serde_json::json!({ "results": ["a", "b"] }))
        );
        // The text stays what it was before structured results.
        let text = &list.content[0].as_text().unwrap().text;
        assert_eq!(text, "[\n  \"a\",\n  \"b\"\n]");

        let object = serde_json::json!({ "id": 1 });
        assert_eq!(
            json_result(&object).unwrap().structured_content,
            Some(object)
        );
    }

    #[test]
    fn tool_call_metrics_label_known_tools_and_group_unknown_names() {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let handle = recorder.handle();
        let router = LektonMcpServer::tool_router();
        let elapsed = std::time::Duration::from_millis(5);

        metrics::with_local_recorder(&recorder, || {
            record_mcp_tool_call(
                mcp_tool_label(&router, "search_documents"),
                &Ok(CallToolResult::success(vec![Content::text("abcd")])),
                elapsed,
            );
            record_mcp_tool_call(
                mcp_tool_label(&router, "get_index"),
                &Ok(CallToolResult::error(vec![Content::text("boom")])),
                elapsed,
            );
            record_mcp_tool_call(
                mcp_tool_label(&router, "made_up_tool_42"),
                &Err(McpError::invalid_params("no such tool", None)),
                elapsed,
            );
        });

        let out = handle.render();
        assert!(
            out.contains(r#"lekton_mcp_tool_calls_total{tool="search_documents",outcome="ok"} 1"#)
        );
        assert!(out.contains(r#"lekton_mcp_tool_calls_total{tool="get_index",outcome="error"} 1"#));
        assert!(out.contains(r#"lekton_mcp_tool_calls_total{tool="unknown",outcome="error"} 1"#));
        assert!(
            !out.contains("made_up_tool_42"),
            "client-supplied names must not become labels"
        );
        assert!(out.contains(r#"lekton_mcp_tool_response_bytes_sum{tool="search_documents"} 4"#));
    }

    #[test]
    fn paginate_windows_results_and_reports_has_more() {
        let items: Vec<usize> = (0..10).collect();

        let p = paginate(items.clone(), 0, 4);
        assert_eq!(p.items, vec![0, 1, 2, 3]);
        assert_eq!(p.total, 10);
        assert!(p.has_more, "more than one page remains");

        let p = paginate(items.clone(), 8, 4);
        assert_eq!(p.items, vec![8, 9]);
        assert!(!p.has_more, "last partial page has no more");

        let p = paginate(items.clone(), 20, 4);
        assert!(
            p.items.is_empty(),
            "offset past the end yields an empty page"
        );
        assert_eq!(p.total, 10);
        assert!(!p.has_more);

        let p = paginate(items, 0, 100);
        assert_eq!(p.items.len(), 10);
        assert!(!p.has_more, "a limit larger than the set fits everything");
    }

    #[test]
    fn feedback_limits_reject_oversized_text_and_arrays() {
        // Within limits → Ok.
        assert!(validate_feedback_limits(&[("title", "short")], &[("ids", 3)]).is_ok());

        // Oversized text field → Err naming the field.
        let long = "x".repeat(MAX_FEEDBACK_FIELD_CHARS + 1);
        let err = validate_feedback_limits(&[("summary", long.as_str())], &[]).unwrap_err();
        assert!(err.contains("summary"));

        // Oversized array → Err naming the field.
        let err = validate_feedback_limits(&[], &[("ids", MAX_FEEDBACK_ITEMS + 1)]).unwrap_err();
        assert!(err.contains("ids"));
    }

    #[test]
    fn paginated_json_wraps_items_with_metadata() {
        let page = paginate(
            vec![serde_json::json!({"n": 1}), serde_json::json!({"n": 2})],
            0,
            1,
        );
        let body = paginated_json("schemas", page);
        assert_eq!(body["schemas"].as_array().unwrap().len(), 1);
        assert_eq!(body["pagination"]["total"], 2);
        assert_eq!(body["pagination"]["has_more"], true);
    }

    fn prompt(
        slug: &str,
        default_primary: bool,
        publish_to_mcp: bool,
        cost: ContextCost,
    ) -> Prompt {
        Prompt {
            slug: slug.to_string(),
            name: slug.to_string(),
            description: "Prompt".to_string(),
            s3_key: format!("prompts/{}.yaml", slug.replace('/', "_")),
            access_level: "internal".to_string(),
            status: PromptStatus::Active,
            owner: "platform".to_string(),
            last_updated: Utc::now(),
            tags: vec![],
            variables: vec![],
            publish_to_mcp,
            default_primary,
            context_cost: cost,
            content_hash: Some("sha256:x".to_string()),
            metadata_hash: Some("sha256:y".to_string()),
            is_archived: false,
        }
    }

    fn user_ctx() -> UserContext {
        UserContext {
            user: AuthenticatedUser {
                user_id: "u1".to_string(),
                email: "u1@example.com".to_string(),
                name: None,
                is_admin: false,
            },
            effective_access_levels: vec!["internal".to_string()],
            budget_plan: None,
            can_write: false,
            can_read_draft: false,
            can_write_draft: false,
        }
    }

    #[test]
    fn select_context_prompts_uses_primary_plus_favorites_and_honors_hidden() {
        let prompts = vec![
            prompt("prompts/code-review", true, true, ContextCost::Low),
            prompt(
                "prompts/architecture-analysis",
                true,
                true,
                ContextCost::Medium,
            ),
            prompt(
                "prompts/git-history-sanitizer",
                false,
                true,
                ContextCost::High,
            ),
        ];

        let preferences = vec![
            UserPromptPreference {
                id: "p1".into(),
                user_id: "u1".into(),
                prompt_slug: "prompts/architecture-analysis".into(),
                is_favorite: false,
                is_hidden: true,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            },
            UserPromptPreference {
                id: "p2".into(),
                user_id: "u1".into(),
                prompt_slug: "prompts/git-history-sanitizer".into(),
                is_favorite: true,
                is_hidden: false,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            },
        ];

        let entries = select_context_prompts(&user_ctx(), &prompts, &preferences);
        let pairs: Vec<(&str, &str)> = entries
            .iter()
            .map(|(prompt, reason)| (prompt.slug.as_str(), *reason))
            .collect();

        assert_eq!(
            pairs,
            vec![
                ("prompts/code-review", "default_primary"),
                ("prompts/git-history-sanitizer", "favorite"),
            ]
        );
    }

    #[test]
    fn estimate_context_cost_returns_warning_over_threshold() {
        let prompts = [
            prompt("prompts/a", true, true, ContextCost::High),
            prompt("prompts/b", true, true, ContextCost::High),
            prompt("prompts/c", true, true, ContextCost::Medium),
        ];
        let refs: Vec<&Prompt> = prompts.iter().collect();
        let (cost, warnings) = estimate_context_cost(&refs);
        assert_eq!(cost, "medium");
        assert!(!warnings.is_empty());
    }

    #[test]
    fn prompt_mcp_entry_uses_slug_and_declared_variables() {
        let mut prompt = prompt("prompts/code-review", true, true, ContextCost::Low);
        prompt.name = "Code Review".into();
        prompt.description = "Review a patch before merge".into();
        prompt.variables = vec![PromptVariable {
            name: "diff".into(),
            description: "Unified diff to inspect".into(),
            required: true,
        }];

        let entry = prompt_mcp_entry(&prompt);
        assert_eq!(entry.name, "prompts/code-review");
        assert_eq!(entry.title.as_deref(), Some("Code Review"));
        assert_eq!(
            entry.description.as_deref(),
            Some("Review a patch before merge")
        );
        let arguments = entry.arguments.expect("prompt arguments");
        assert_eq!(arguments.len(), 1);
        assert_eq!(arguments[0].name, "diff");
        assert_eq!(arguments[0].required, Some(true));
    }

    #[test]
    fn render_prompt_body_replaces_declared_arguments() {
        let body = "Review the following diff:\n{{diff}}\nSummary: {{ summary }}";
        let arguments = serde_json::Map::from_iter([
            ("diff".into(), serde_json::Value::String("+new line".into())),
            (
                "summary".into(),
                serde_json::Value::String("fast path".into()),
            ),
        ]);

        let rendered = render_prompt_body(body, Some(&arguments));
        assert_eq!(
            rendered,
            "Review the following diff:\n+new line\nSummary: fast path"
        );
    }

    #[test]
    fn docs_resource_uri_round_trip_uses_slug() {
        let uri = document_resource_uri("hr/ferie");
        assert_eq!(uri, "lekton://docs/hr/ferie");
        assert_eq!(slug_from_docs_uri(&uri).unwrap(), "hr/ferie");
    }

    #[test]
    fn docs_resource_uri_requires_docs_scheme_and_non_empty_slug() {
        assert!(slug_from_docs_uri("file://notes").is_err());
        assert!(slug_from_docs_uri("lekton://docs/").is_err());
    }
}
