use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::db::access_level_repository::AccessLevelRepository;
#[cfg(feature = "ssr")]
use crate::db::models::{Schema, SchemaVersion};
#[cfg(feature = "ssr")]
use crate::db::schema_repository::SchemaRepository;
#[cfg(feature = "ssr")]
use crate::error::AppError;
#[cfg(feature = "ssr")]
use crate::storage::client::StorageClient;

/// Request payload for ingesting a schema version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestSchemaRequest {
    pub service_token: String,
    pub name: String,
    pub schema_type: String,
    pub version: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default = "default_public")]
    pub access_level: String,
    #[serde(default)]
    pub service_owner: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub content: String,
}

fn default_status() -> String {
    "stable".to_string()
}

fn default_public() -> String {
    "public".to_string()
}

/// Response from a successful schema ingestion.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IngestSchemaResponse {
    pub message: String,
    pub name: String,
    pub version: String,
    pub s3_key: String,
    #[serde(default = "default_true")]
    pub changed: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct SchemaSyncEntry {
    pub name: String,
    pub version: String,
    pub content_hash: String,
    #[serde(default)]
    pub metadata_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SchemaSyncRequest {
    pub service_token: String,
    pub schemas: Vec<SchemaSyncEntry>,
    #[serde(default)]
    pub archive_missing: bool,
}

#[derive(Debug, Serialize)]
pub struct SchemaSyncResponse {
    pub to_upload: Vec<String>,
    pub to_archive: Vec<String>,
    pub unchanged: Vec<String>,
}

/// Response for listing schemas.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchemaListItem {
    pub name: String,
    pub schema_type: String,
    pub service_owner: String,
    pub latest_version: Option<String>,
    pub version_count: usize,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Response for a single schema with all versions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaDetail {
    pub name: String,
    pub schema_type: String,
    pub service_owner: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub versions: Vec<SchemaVersionInfo>,
}

/// Version info returned in API responses.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaVersionInfo {
    pub version: String,
    pub status: String,
    pub access_level: String,
    pub s3_key: String,
}

/// The default version of a schema for API response types: the latest stable
/// one (see [`crate::db::models::latest_schema_version`]).
pub fn latest_version_info(versions: &[SchemaVersionInfo]) -> Option<&SchemaVersionInfo> {
    crate::db::models::preferred_version_index(
        versions
            .iter()
            .map(|v| (v.version.as_str(), v.status.as_str())),
    )
    .map(|index| &versions[index])
}

#[cfg(feature = "ssr")]
const VALID_SCHEMA_TYPES: &[&str] = &["openapi", "asyncapi", "jsonschema"];
#[cfg(feature = "ssr")]
const VALID_STATUSES: &[&str] = &["stable", "beta", "deprecated"];

#[cfg(feature = "ssr")]
pub struct SchemaIngestContext<'a> {
    pub schema_repo: &'a dyn SchemaRepository,
    pub storage: &'a dyn StorageClient,
    pub access_level_repo: &'a dyn AccessLevelRepository,
    pub service_token_repo: &'a dyn crate::db::service_token_repository::ServiceTokenRepository,
    pub audit_repo: &'a dyn crate::db::audit_repository::AuditRepository,
    pub legacy_token: Option<&'a str>,
}

#[cfg(feature = "ssr")]
fn schema_version_ref(name: &str, version: &str) -> String {
    format!("{name}@{version}")
}

#[cfg(feature = "ssr")]
fn schema_level_visible(access_level: &str, allowed_levels: Option<&[String]>) -> bool {
    match allowed_levels {
        None => true,
        Some(levels) => levels.iter().any(|level| level == access_level),
    }
}

#[cfg(feature = "ssr")]
fn visible_versions<'a>(
    schema: &'a Schema,
    allowed_levels: Option<&[String]>,
) -> Vec<&'a SchemaVersion> {
    schema
        .versions
        .iter()
        .filter(|version| !version.is_archived)
        .filter(|version| schema_level_visible(&version.access_level, allowed_levels))
        .collect()
}

#[cfg(feature = "ssr")]
fn compute_schema_content_hash(content: &str) -> String {
    format!(
        "sha256:{}",
        crate::auth::token_service::TokenService::hash_token(content)
    )
}

/// File extension (`"json"` or `"yaml"`) for a schema's stored object key.
///
/// Detects the format by attempting a strict JSON parse first — every JSON
/// document is also valid YAML, so YAML must be the fallback. A leading BOM is
/// ignored. Mirrors the parse order in [`extract_schema_endpoints`], replacing
/// the previous `starts_with('{')` heuristic that mis-stored array-rooted or
/// BOM-prefixed JSON as `.yaml`.
#[cfg(feature = "ssr")]
fn schema_content_extension(content: &str) -> &'static str {
    let trimmed = content.trim_start_matches('\u{feff}');
    if serde_json::from_str::<serde_json::Value>(trimmed).is_ok() {
        "json"
    } else {
        "yaml"
    }
}

#[cfg(feature = "ssr")]
pub fn compute_schema_metadata_hash(status: &str, access_level: &str) -> String {
    let canonical = format!(
        "status={status}\naccess_level={}",
        access_level.to_lowercase()
    );
    compute_schema_content_hash(&canonical)
}

/// Core schema ingestion logic.
#[cfg(feature = "ssr")]
pub async fn process_schema_ingest(
    ctx: &SchemaIngestContext<'_>,
    request: IngestSchemaRequest,
) -> Result<IngestSchemaResponse, AppError> {
    use super::{publication_audit::PublicationAudit, token_validation};
    use crate::db::audit_repository::PublicationCounts;

    let token = token_validation::authenticate_artifact_token(
        ctx.service_token_repo,
        ctx.legacy_token,
        &request.service_token,
    )
    .await?;
    let actor = token.as_ref().map_or("legacy", |t| t.id.as_str());
    let audit = PublicationAudit::schema(ctx.audit_repo, actor, &request.name, &request.version);
    let permission = token_validation::authorize_artifact(
        ctx.service_token_repo,
        token.as_ref(),
        &request.name,
        "schema",
    )
    .await;
    audit.begin(permission).await?;
    let result = ingest_authorized_schema(ctx, request).await;
    audit
        .complete(result, |response| {
            Some(PublicationCounts::ingested(response.changed))
        })
        .await
}

#[cfg(feature = "ssr")]
async fn ingest_authorized_schema(
    ctx: &SchemaIngestContext<'_>,
    request: IngestSchemaRequest,
) -> Result<IngestSchemaResponse, AppError> {
    if request.name.trim().is_empty() {
        return Err(AppError::BadRequest("Schema name cannot be empty".into()));
    }
    if request.name.contains("..") {
        return Err(AppError::BadRequest(
            "Schema name must not contain '..'".into(),
        ));
    }
    if request.name.starts_with('/') {
        return Err(AppError::BadRequest(
            "Schema name must not start with '/'".into(),
        ));
    }
    if request.version.trim().is_empty() {
        return Err(AppError::BadRequest("Version cannot be empty".into()));
    }
    if !VALID_SCHEMA_TYPES.contains(&request.schema_type.as_str()) {
        return Err(AppError::BadRequest(format!(
            "Invalid schema type '{}'. Expected: {}",
            request.schema_type,
            VALID_SCHEMA_TYPES.join(", ")
        )));
    }
    if !VALID_STATUSES.contains(&request.status.as_str()) {
        return Err(AppError::BadRequest(format!(
            "Invalid status '{}'. Expected: {}",
            request.status,
            VALID_STATUSES.join(", ")
        )));
    }
    if request.access_level.trim().is_empty() {
        return Err(AppError::BadRequest("Access level cannot be empty".into()));
    }

    let access_level = request.access_level.to_lowercase();
    if !ctx.access_level_repo.exists(&access_level).await? {
        return Err(AppError::BadRequest(format!(
            "Unknown access level: '{access_level}'"
        )));
    }

    let new_content_hash = compute_schema_content_hash(&request.content);
    let new_metadata_hash = compute_schema_metadata_hash(&request.status, &access_level);
    let extension = schema_content_extension(&request.content);
    let s3_key = format!("schemas/{}/{}.{}", request.name, request.version, extension);

    let existing = ctx.schema_repo.find_by_name(&request.name).await?;
    let existing_version = existing.as_ref().and_then(|schema| {
        schema
            .versions
            .iter()
            .find(|v| v.version == request.version)
    });

    if let Some(existing_schema_type) = existing
        .as_ref()
        .filter(|schema| schema.schema_type != request.schema_type)
        .map(|schema| schema.schema_type.clone())
    {
        return Err(AppError::BadRequest(format!(
            "Schema '{}' already exists with type '{}'",
            request.name, existing_schema_type
        )));
    }

    let content_changed = existing_version.and_then(|version| version.content_hash.as_deref())
        != Some(new_content_hash.as_str());
    let version_metadata_changed = existing_version.is_none_or(|version| {
        version.status != request.status
            || version.access_level != access_level
            || version.is_archived
            || version.metadata_hash.as_deref() != Some(new_metadata_hash.as_str())
    });
    let schema_metadata_changed = existing.as_ref().is_none_or(|schema| {
        schema.service_owner != request.service_owner || schema.tags != request.tags
    });

    if !content_changed && !version_metadata_changed && !schema_metadata_changed {
        return Ok(IngestSchemaResponse {
            message: "Schema unchanged".to_string(),
            name: request.name,
            version: request.version,
            s3_key,
            changed: false,
        });
    }

    // The key follows the content format, so a version re-ingested as JSON
    // after YAML (or the reverse) moves to a new object.
    // Only new content is uploaded: an unchanged body keeps the key it has.
    let replaced_key = existing_version
        .map(|v| v.s3_key.clone())
        .filter(|old| *old != s3_key);
    let (s3_key, replaced_key) = match replaced_key {
        Some(old) if !content_changed => (old, None),
        other => (s3_key, other),
    };

    let endpoints = extract_schema_endpoints(&request.schema_type, &request.content);

    if content_changed {
        ctx.storage
            .put_object(&s3_key, request.content.into_bytes())
            .await?;
    }

    let mut versions = existing
        .as_ref()
        .map(|schema| schema.versions.clone())
        .unwrap_or_default();

    let updated_version = SchemaVersion {
        version: request.version.clone(),
        s3_key: s3_key.clone(),
        status: request.status,
        access_level,
        content_hash: Some(new_content_hash),
        metadata_hash: Some(new_metadata_hash),
        is_archived: false,
        endpoints,
    };

    if let Some(version) = versions.iter_mut().find(|v| v.version == request.version) {
        *version = updated_version;
    } else {
        versions.push(updated_version);
    }

    let schema = Schema {
        name: request.name.clone(),
        schema_type: request.schema_type,
        service_owner: request.service_owner,
        tags: request.tags,
        versions,
    };
    ctx.schema_repo.create_or_update(schema).await?;

    if let Some(old_key) = replaced_key {
        if let Err(e) = ctx.storage.delete_object(&old_key).await {
            tracing::warn!(key = %old_key, "Failed to delete the schema version's old object: {e}");
        }
    }

    Ok(IngestSchemaResponse {
        message: "Schema version ingested successfully".to_string(),
        name: request.name,
        version: request.version,
        s3_key,
        changed: true,
    })
}

/// Core sync logic for schemas.
#[cfg(feature = "ssr")]
pub async fn process_schema_sync(
    schema_repo: &dyn SchemaRepository,
    service_token_repo: &dyn crate::db::service_token_repository::ServiceTokenRepository,
    legacy_token: Option<&str>,
    audit_repo: &dyn crate::db::audit_repository::AuditRepository,
    request: SchemaSyncRequest,
) -> Result<SchemaSyncResponse, AppError> {
    use super::publication_audit::PublicationAudit;
    use crate::db::audit_repository::{Outcome, PublicationCounts, PublicationOperation};
    use std::collections::HashMap;

    let token = crate::api::token_validation::resolve_service_token(
        service_token_repo,
        legacy_token,
        &request.service_token,
    )
    .await?;
    // Only archiving writes. Without it a sync is a comparison.
    let audit = request.archive_missing.then(|| {
        PublicationAudit::sync(
            audit_repo,
            token.id.as_deref().unwrap_or("legacy"),
            PublicationOperation::SyncSchemas,
        )
    });
    let allowed = crate::api::sync::ensure_writable(&token).and_then(|()| {
        match request
            .schemas
            .iter()
            .find(|entry| !crate::api::sync::scope_matches_any(&entry.name, &token.scopes))
        {
            Some(entry) => Err(AppError::Forbidden(format!(
                "Token does not have access to schema '{}'",
                entry.name
            ))),
            None => Ok(()),
        }
    });
    if let Err(error) = allowed {
        if let Some(audit) = &audit {
            audit.finish(Outcome::Denied, None).await;
        }
        return Err(error);
    }
    let scopes = token.scopes;

    let mut server_versions: HashMap<String, (String, String, Option<String>, Option<String>)> =
        HashMap::new();
    for scope in &scopes {
        if scope == "*" {
            for schema in schema_repo.find_by_name_prefix("").await? {
                for version in schema.versions.into_iter().filter(|v| !v.is_archived) {
                    server_versions.insert(
                        schema_version_ref(&schema.name, &version.version),
                        (
                            schema.name.clone(),
                            version.version.clone(),
                            version.content_hash,
                            version.metadata_hash,
                        ),
                    );
                }
            }
        } else if let Some(prefix) = scope.strip_suffix("/*") {
            for schema in schema_repo.find_by_name_prefix(prefix).await? {
                for version in schema.versions.into_iter().filter(|v| !v.is_archived) {
                    server_versions.insert(
                        schema_version_ref(&schema.name, &version.version),
                        (
                            schema.name.clone(),
                            version.version.clone(),
                            version.content_hash,
                            version.metadata_hash,
                        ),
                    );
                }
            }
        } else if let Some(schema) = schema_repo.find_by_name(scope).await? {
            for version in schema.versions.into_iter().filter(|v| !v.is_archived) {
                server_versions.insert(
                    schema_version_ref(&schema.name, &version.version),
                    (
                        schema.name.clone(),
                        version.version.clone(),
                        version.content_hash,
                        version.metadata_hash,
                    ),
                );
            }
        }
    }

    let client_versions: HashMap<String, &SchemaSyncEntry> = request
        .schemas
        .iter()
        .map(|entry| (schema_version_ref(&entry.name, &entry.version), entry))
        .collect();

    let mut to_upload = Vec::new();
    let mut unchanged = Vec::new();
    let mut to_archive = Vec::new();

    for entry in &request.schemas {
        let version_ref = schema_version_ref(&entry.name, &entry.version);
        match server_versions.get(&version_ref) {
            Some((_, _, server_content_hash, server_metadata_hash)) => {
                let content_ok =
                    server_content_hash.as_deref() == Some(entry.content_hash.as_str());
                let metadata_ok = match (
                    entry.metadata_hash.as_deref(),
                    server_metadata_hash.as_deref(),
                ) {
                    (Some(client), Some(server)) => client == server,
                    (Some(_), None) => false,
                    (None, _) => true,
                };
                if content_ok && metadata_ok {
                    unchanged.push(version_ref);
                } else {
                    to_upload.push(version_ref);
                }
            }
            None => to_upload.push(version_ref),
        }
    }

    for version_ref in server_versions.keys() {
        if !client_versions.contains_key(version_ref) {
            to_archive.push(version_ref.clone());
        }
    }

    to_upload.sort();
    unchanged.sort();
    to_archive.sort();

    if let Some(audit) = audit.filter(|_| !to_archive.is_empty()) {
        audit.request().await?;
        let mut counts = PublicationCounts {
            pending_upload: to_upload.len(),
            unchanged: unchanged.len(),
            archive_candidates: to_archive.len(),
            ..Default::default()
        };
        let mut result = Ok(());
        for version_ref in &to_archive {
            let (name, version, _, _) = &server_versions[version_ref];
            result = schema_repo.set_version_archived(name, version, true).await;
            if result.is_err() {
                break;
            }
            counts.archive(version_ref);
        }
        let outcome = if result.is_ok() {
            Outcome::Applied
        } else {
            Outcome::Unknown
        };
        audit.finish(outcome, Some(counts)).await;
        result?;
    }

    Ok(SchemaSyncResponse {
        to_upload,
        to_archive,
        unchanged,
    })
}

/// Core logic to list all schemas visible to the caller.
#[cfg(feature = "ssr")]
pub async fn process_list_schemas(
    schema_repo: &dyn SchemaRepository,
    allowed_levels: Option<&[String]>,
) -> Result<Vec<SchemaListItem>, AppError> {
    let schemas = schema_repo.list_summaries().await?;

    Ok(schemas
        .into_iter()
        .filter_map(|schema| {
            let visible = visible_versions(&schema, allowed_levels);
            if visible.is_empty() {
                return None;
            }

            let latest =
                crate::db::models::latest_schema_version_refs(&visible).map(|v| v.version.clone());

            Some(SchemaListItem {
                name: schema.name.clone(),
                schema_type: schema.schema_type.clone(),
                service_owner: schema.service_owner.clone(),
                latest_version: latest,
                version_count: visible.len(),
                tags: schema.tags.clone(),
            })
        })
        .collect())
}

/// Core logic to get a schema's details.
#[cfg(feature = "ssr")]
pub async fn process_get_schema(
    schema_repo: &dyn SchemaRepository,
    name: &str,
    allowed_levels: Option<&[String]>,
) -> Result<SchemaDetail, AppError> {
    let schema = schema_repo.find_by_name_summary(name).await?;
    let schema =
        schema.ok_or_else(|| AppError::NotFound(format!("Schema '{}' not found", name)))?;

    let versions = visible_versions(&schema, allowed_levels);
    if versions.is_empty() {
        return Err(AppError::NotFound(format!("Schema '{}' not found", name)));
    }

    Ok(SchemaDetail {
        name: schema.name.clone(),
        schema_type: schema.schema_type.clone(),
        service_owner: schema.service_owner.clone(),
        tags: schema.tags.clone(),
        versions: versions
            .into_iter()
            .map(|v| SchemaVersionInfo {
                version: v.version.clone(),
                status: v.status.clone(),
                access_level: v.access_level.clone(),
                s3_key: v.s3_key.clone(),
            })
            .collect(),
    })
}

/// Core logic to get a specific schema version's content from S3.
#[cfg(feature = "ssr")]
pub async fn process_get_schema_content(
    schema_repo: &dyn SchemaRepository,
    storage: &dyn StorageClient,
    name: &str,
    version: &str,
    allowed_levels: Option<&[String]>,
) -> Result<String, AppError> {
    let ver = schema_repo
        .find_version_s3_key(name, version)
        .await?
        .filter(|v| !v.is_archived && schema_level_visible(&v.access_level, allowed_levels))
        .ok_or_else(|| {
            AppError::NotFound(format!(
                "Version '{}' not found for schema '{}'",
                version, name
            ))
        })?;

    let content_bytes = storage.get_object(&ver.s3_key).await?;
    let content_bytes = content_bytes.ok_or_else(|| {
        AppError::NotFound(format!(
            "Schema content not found in storage for '{}/{}'",
            name, version
        ))
    })?;

    String::from_utf8(content_bytes)
        .map_err(|e| AppError::Internal(format!("Invalid UTF-8 in schema content: {e}")))
}

/// Extracts API operations from a schema document for indexing.
///
/// Returns an empty list for JSON Schema or unrecognised formats.
/// Parsing errors are silently ignored so a malformed spec never blocks ingest.
#[cfg(feature = "ssr")]
pub fn extract_schema_endpoints(
    schema_type: &str,
    content: &str,
) -> Vec<crate::db::models::SchemaEndpoint> {
    let value: serde_json::Value = if let Ok(v) = serde_json::from_str(content) {
        v
    } else if let Ok(v) = serde_saphyr::from_str::<serde_json::Value>(content) {
        v
    } else {
        return vec![];
    };

    match schema_type {
        "openapi" => extract_openapi_endpoints(&value),
        "asyncapi" => extract_asyncapi_endpoints(&value),
        _ => vec![],
    }
}

#[cfg(feature = "ssr")]
fn extract_openapi_endpoints(spec: &serde_json::Value) -> Vec<crate::db::models::SchemaEndpoint> {
    use crate::db::models::SchemaEndpoint;

    let Some(paths) = spec.get("paths").and_then(|p| p.as_object()) else {
        return vec![];
    };

    const METHODS: &[&str] = &["get", "post", "put", "delete", "patch", "options", "head"];

    let mut endpoints = vec![];
    for (path, path_item) in paths {
        for method in METHODS {
            if let Some(operation) = path_item.get(method) {
                let summary = operation
                    .get("summary")
                    .and_then(|s| s.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                endpoints.push(SchemaEndpoint {
                    method: method.to_uppercase(),
                    path: path.clone(),
                    summary,
                });
            }
        }
    }
    endpoints
}

#[cfg(feature = "ssr")]
fn extract_asyncapi_endpoints(spec: &serde_json::Value) -> Vec<crate::db::models::SchemaEndpoint> {
    use crate::db::models::SchemaEndpoint;

    let mut endpoints = vec![];

    // AsyncAPI v2: channels → publish / subscribe
    if let Some(channels) = spec.get("channels").and_then(|c| c.as_object()) {
        for (channel, channel_item) in channels {
            for action in &["publish", "subscribe"] {
                if let Some(operation) = channel_item.get(action) {
                    let summary = operation
                        .get("summary")
                        .and_then(|s| s.as_str())
                        .filter(|s| !s.is_empty())
                        .map(|s| s.to_string());
                    endpoints.push(SchemaEndpoint {
                        method: action.to_string(),
                        path: channel.clone(),
                        summary,
                    });
                }
            }
        }
    }

    // AsyncAPI v3: top-level operations with action + channel $ref
    if let Some(operations) = spec.get("operations").and_then(|o| o.as_object()) {
        for (op_name, operation) in operations {
            let action = operation
                .get("action")
                .and_then(|a| a.as_str())
                .unwrap_or("send")
                .to_string();
            let channel = operation
                .get("channel")
                .and_then(|c| c.get("$ref"))
                .and_then(|r| r.as_str())
                .and_then(|r| r.strip_prefix("#/channels/"))
                .unwrap_or(op_name.as_str())
                .to_string();
            let summary = operation
                .get("summary")
                .and_then(|s| s.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string());
            endpoints.push(SchemaEndpoint {
                method: action,
                path: channel,
                summary,
            });
        }
    }

    endpoints
}

/// Axum handler for `POST /api/v1/schemas`.
#[cfg(feature = "ssr")]
pub async fn ingest_schema_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    axum::Json(request): axum::Json<IngestSchemaRequest>,
) -> Result<axum::Json<IngestSchemaResponse>, AppError> {
    let response = process_schema_ingest(
        &SchemaIngestContext {
            schema_repo: state.schema_repo.as_ref(),
            storage: state.storage_client.as_ref(),
            access_level_repo: state.access_level_repo.as_ref(),
            service_token_repo: state.service_token_repo.as_ref(),
            audit_repo: state.audit_repo.as_ref(),
            legacy_token: state.service_token.as_deref(),
        },
        request,
    )
    .await?;

    Ok(axum::Json(response))
}

/// Axum handler for `POST /api/v1/schemas/sync`.
#[cfg(feature = "ssr")]
pub async fn schema_sync_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    axum::Json(request): axum::Json<SchemaSyncRequest>,
) -> Result<axum::Json<SchemaSyncResponse>, AppError> {
    let response = process_schema_sync(
        state.schema_repo.as_ref(),
        state.service_token_repo.as_ref(),
        state.service_token.as_deref(),
        state.audit_repo.as_ref(),
        request,
    )
    .await?;

    Ok(axum::Json(response))
}

/// Axum handler for `GET /api/v1/schemas`.
#[cfg(feature = "ssr")]
pub async fn list_schemas_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    crate::auth::extractor::OptionalAuthUser(user): crate::auth::extractor::OptionalAuthUser,
) -> Result<axum::Json<Vec<SchemaListItem>>, AppError> {
    let (allowed_levels, _) = crate::app::resolve_user_visibility(&state, user.as_ref()).await?;
    let result =
        process_list_schemas(state.schema_repo.as_ref(), allowed_levels.as_deref()).await?;
    Ok(axum::Json(result))
}

/// Axum handler for `GET /api/v1/schemas/:name`.
#[cfg(feature = "ssr")]
pub async fn get_schema_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    crate::auth::extractor::OptionalAuthUser(user): crate::auth::extractor::OptionalAuthUser,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Result<axum::Json<SchemaDetail>, AppError> {
    let (allowed_levels, _) = crate::app::resolve_user_visibility(&state, user.as_ref()).await?;
    let result =
        process_get_schema(state.schema_repo.as_ref(), &name, allowed_levels.as_deref()).await?;
    Ok(axum::Json(result))
}

/// Axum handler for `GET /api/v1/schemas/:name/:version`.
#[cfg(feature = "ssr")]
pub async fn get_schema_version_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    crate::auth::extractor::OptionalAuthUser(user): crate::auth::extractor::OptionalAuthUser,
    axum::extract::Path((name, version)): axum::extract::Path<(String, String)>,
) -> Result<axum::response::Response, AppError> {
    use axum::response::IntoResponse;

    let (allowed_levels, _) = crate::app::resolve_user_visibility(&state, user.as_ref()).await?;
    let content = process_get_schema_content(
        state.schema_repo.as_ref(),
        state.storage_client.as_ref(),
        &name,
        &version,
        allowed_levels.as_deref(),
    )
    .await?;

    Ok((
        [(axum::http::header::CACHE_CONTROL, "private, max-age=3600")],
        content,
    )
        .into_response())
}

/// Handler for `GET /api/v1/schemas/{*name}` supporting multi-segment schema names.
///
/// - No `?version` param → returns schema detail JSON.
/// - `?version=<ver>` param → returns schema content bytes (S3 artifact).
///
/// The explicit `?version=` query param replaces the old `rsplit_once('/')` heuristic
/// that was ambiguous for scoped schema names (e.g. `payments/api`).
#[cfg(feature = "ssr")]
pub async fn get_schema_route_handler(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    crate::auth::extractor::OptionalAuthUser(user): crate::auth::extractor::OptionalAuthUser,
    axum::extract::Path(name): axum::extract::Path<String>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<axum::response::Response, AppError> {
    use axum::response::IntoResponse;

    let (allowed_levels, _) = crate::app::resolve_user_visibility(&state, user.as_ref()).await?;

    if let Some(version) = params.get("version") {
        let content = process_get_schema_content(
            state.schema_repo.as_ref(),
            state.storage_client.as_ref(),
            &name,
            version,
            allowed_levels.as_deref(),
        )
        .await?;

        return Ok((
            [(axum::http::header::CACHE_CONTROL, "private, max-age=3600")],
            content,
        )
            .into_response());
    }

    let detail =
        process_get_schema(state.schema_repo.as_ref(), &name, allowed_levels.as_deref()).await?;
    metrics::counter!("lekton_schema_views_total").increment(1);
    Ok(axum::Json(detail).into_response())
}

/// Axum handler for `POST /api/v1/admin/schemas/reindex-endpoints`.
#[cfg(feature = "ssr")]
pub async fn trigger_schema_endpoint_reindex_handler(
    crate::auth::extractor::RequiredAuthUser(user): crate::auth::extractor::RequiredAuthUser,
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
) -> Result<(axum::http::StatusCode, axum::Json<serde_json::Value>), AppError> {
    use std::sync::atomic::Ordering;

    crate::auth::guard::require_permission(
        &state,
        &user,
        crate::auth::authorization::Permission::SchemasReindex,
        &crate::auth::authorization::Scope::Global,
    )
    .await?;

    let reindex = &state.schema_endpoint_reindex_state;

    if reindex
        .is_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Ok((
            axum::http::StatusCode::CONFLICT,
            axum::Json(serde_json::json!({
                "message": "Schema endpoint re-index is already in progress",
                "progress": reindex.progress.load(Ordering::Relaxed),
            })),
        ));
    }

    let reindex_arc = state.schema_endpoint_reindex_state.clone();
    let schema_repo = state.schema_repo.clone();
    let storage = state.storage_client.clone();

    tokio::spawn(async move {
        crate::schema::reindex::run_schema_endpoint_reindex(reindex_arc, schema_repo, storage)
            .await;
    });

    Ok((
        axum::http::StatusCode::ACCEPTED,
        axum::Json(serde_json::json!({"message": "Schema endpoint re-index started"})),
    ))
}

/// Axum handler for `GET /api/v1/admin/schemas/reindex-endpoints/status`.
#[cfg(feature = "ssr")]
pub async fn schema_endpoint_reindex_status_handler(
    crate::auth::extractor::RequiredAuthUser(user): crate::auth::extractor::RequiredAuthUser,
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
) -> Result<axum::Json<serde_json::Value>, AppError> {
    use std::sync::atomic::Ordering;

    let authority = crate::auth::guard::require_permission(
        &state,
        &user,
        crate::auth::authorization::Permission::SchemasReindex,
        &crate::auth::authorization::Scope::Global,
    )
    .await?;

    let reindex = &state.schema_endpoint_reindex_state;
    let (failed, skipped, last_error) = reindex.outcome.snapshot();
    let last_error = authority.reindex_error(last_error);
    Ok(axum::Json(serde_json::json!({
        "is_running": reindex.is_running.load(Ordering::Acquire),
        "progress": reindex.progress.load(Ordering::Relaxed),
        "failed": failed,
        "skipped": skipped,
        "last_error": last_error,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::Mutex;

    use crate::db::auth_models::AccessLevelEntity;
    use crate::db::service_token_models::ServiceToken;
    use crate::db::service_token_repository::ServiceTokenRepository;
    use crate::test_utils::MockStorage;
    use chrono::Utc;

    struct MockAccessLevelRepo;

    #[async_trait]
    impl AccessLevelRepository for MockAccessLevelRepo {
        async fn create(&self, _: AccessLevelEntity) -> Result<(), AppError> {
            Ok(())
        }
        async fn find_by_name(&self, name: &str) -> Result<Option<AccessLevelEntity>, AppError> {
            Ok(if name.is_empty() {
                None
            } else {
                Some(AccessLevelEntity {
                    name: name.to_string(),
                    label: name.to_string(),
                    description: String::new(),
                    inherits_from: vec![],
                    is_system: false,
                    created_at: Utc::now(),
                })
            })
        }
        async fn list_all(&self) -> Result<Vec<AccessLevelEntity>, AppError> {
            Ok(vec![])
        }
        async fn update(
            &self,
            _: &AccessLevelEntity,
            _: AccessLevelEntity,
        ) -> Result<(), AppError> {
            Ok(())
        }
        async fn delete(&self, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn exists(&self, name: &str) -> Result<bool, AppError> {
            Ok(!name.trim().is_empty() && name != "unknown")
        }
        async fn references(&self, _name: &str) -> Result<Vec<&'static str>, AppError> {
            Ok(vec![])
        }
        async fn seed_defaults(&self) -> Result<(), AppError> {
            Ok(())
        }
        async fn compute_effective_levels(
            &self,
            roots: &[String],
        ) -> Result<Vec<String>, AppError> {
            Ok(roots.to_vec())
        }
    }

    struct MockServiceTokenRepo;

    #[async_trait]
    impl ServiceTokenRepository for MockServiceTokenRepo {
        async fn limit_unlimited_pat(
            &self,
            _: &str,
            _: &[crate::auth::authorization::Grant],
            _: Option<&[String]>,
            _: bool,
        ) -> Result<bool, AppError> {
            unimplemented!()
        }
        async fn create(&self, _: ServiceToken) -> Result<(), AppError> {
            unimplemented!()
        }
        async fn find_by_hash(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            Ok(None)
        }
        async fn find_by_name(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            Ok(None)
        }
        async fn find_by_id(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            Ok(None)
        }
        async fn list_all(&self) -> Result<Vec<ServiceToken>, AppError> {
            Ok(vec![])
        }
        async fn deactivate(&self, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn touch_last_used(&self, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn check_scope_overlap(
            &self,
            _: &[String],
            _: Option<&str>,
        ) -> Result<bool, AppError> {
            Ok(false)
        }
        async fn set_active(&self, _: &str, _: bool) -> Result<(), AppError> {
            Ok(())
        }
        async fn list_by_user_id(&self, _: &str) -> Result<Vec<ServiceToken>, AppError> {
            Ok(vec![])
        }
        async fn list_pats_paginated(
            &self,
            _: u64,
            _: u64,
        ) -> Result<(Vec<ServiceToken>, u64), AppError> {
            Ok((vec![], 0))
        }
        async fn delete_pat(&self, _: &str, _: &str) -> Result<(), AppError> {
            Ok(())
        }
    }

    struct MockSchemaRepo {
        schemas: Mutex<Vec<Schema>>,
    }

    impl MockSchemaRepo {
        fn new() -> Self {
            Self {
                schemas: Mutex::new(vec![]),
            }
        }
    }

    #[async_trait]
    impl SchemaRepository for MockSchemaRepo {
        async fn create_or_update(&self, schema: Schema) -> Result<(), AppError> {
            let mut schemas = self.schemas.lock().unwrap();
            schemas.retain(|s| s.name != schema.name);
            schemas.push(schema);
            Ok(())
        }

        async fn find_by_name(&self, name: &str) -> Result<Option<Schema>, AppError> {
            Ok(self
                .schemas
                .lock()
                .unwrap()
                .iter()
                .find(|s| s.name == name)
                .cloned())
        }

        async fn find_by_name_summary(&self, name: &str) -> Result<Option<Schema>, AppError> {
            Ok(self
                .schemas
                .lock()
                .unwrap()
                .iter()
                .find(|s| s.name == name)
                .cloned()
                .map(|mut s| {
                    for v in s.versions.iter_mut() {
                        v.endpoints = vec![];
                    }
                    s
                }))
        }

        async fn list_all(&self) -> Result<Vec<Schema>, AppError> {
            Ok(self.schemas.lock().unwrap().clone())
        }

        async fn list_summaries(&self) -> Result<Vec<Schema>, AppError> {
            Ok(self
                .schemas
                .lock()
                .unwrap()
                .iter()
                .cloned()
                .map(|mut s| {
                    for v in s.versions.iter_mut() {
                        v.endpoints = vec![];
                    }
                    s
                })
                .collect())
        }

        async fn find_by_name_prefix(&self, prefix: &str) -> Result<Vec<Schema>, AppError> {
            let schemas = self.schemas.lock().unwrap();
            Ok(schemas
                .iter()
                .filter(|schema| {
                    prefix.is_empty()
                        || schema.name == prefix
                        || schema.name.starts_with(&format!("{prefix}/"))
                })
                .cloned()
                .collect())
        }

        async fn add_version(
            &self,
            schema_name: &str,
            version: SchemaVersion,
        ) -> Result<(), AppError> {
            let mut schemas = self.schemas.lock().unwrap();
            let schema = schemas
                .iter_mut()
                .find(|s| s.name == schema_name)
                .ok_or_else(|| AppError::NotFound(format!("Schema '{}' not found", schema_name)))?;

            if schema.versions.iter().any(|v| v.version == version.version) {
                return Err(AppError::BadRequest(format!(
                    "Version '{}' already exists",
                    version.version
                )));
            }

            schema.versions.push(version);
            Ok(())
        }

        async fn set_version_archived(
            &self,
            schema_name: &str,
            version: &str,
            archived: bool,
        ) -> Result<(), AppError> {
            let mut schemas = self.schemas.lock().unwrap();
            let schema = schemas
                .iter_mut()
                .find(|s| s.name == schema_name)
                .ok_or_else(|| AppError::NotFound(format!("Schema '{}' not found", schema_name)))?;
            let version = schema
                .versions
                .iter_mut()
                .find(|v| v.version == version)
                .ok_or_else(|| AppError::NotFound("Version not found".into()))?;
            version.is_archived = archived;
            Ok(())
        }

        async fn delete(&self, name: &str) -> Result<(), AppError> {
            let mut schemas = self.schemas.lock().unwrap();
            let len_before = schemas.len();
            schemas.retain(|s| s.name != name);
            if schemas.len() == len_before {
                return Err(AppError::NotFound(format!("Schema '{}' not found", name)));
            }
            Ok(())
        }

        async fn find_version_s3_key(
            &self,
            schema_name: &str,
            version: &str,
        ) -> Result<Option<crate::db::schema_repository::SchemaVersionRef>, AppError> {
            use crate::db::schema_repository::SchemaVersionRef;
            Ok(self
                .schemas
                .lock()
                .unwrap()
                .iter()
                .find(|s| s.name == schema_name)
                .and_then(|s| s.versions.iter().find(|v| v.version == version))
                .map(|v| SchemaVersionRef {
                    s3_key: v.s3_key.clone(),
                    access_level: v.access_level.clone(),
                    is_archived: v.is_archived,
                }))
        }
    }

    fn make_schema_request(token: &str, name: &str, version: &str) -> IngestSchemaRequest {
        IngestSchemaRequest {
            service_token: token.to_string(),
            name: name.to_string(),
            schema_type: "openapi".to_string(),
            version: version.to_string(),
            status: "stable".to_string(),
            access_level: "public".to_string(),
            service_owner: "payments".to_string(),
            tags: vec!["payments".to_string()],
            content: r#"{"openapi": "3.0.0", "info": {"title": "Test", "version": "1.0.0"}}"#
                .to_string(),
        }
    }

    fn ingest_context<'a>(
        repo: &'a MockSchemaRepo,
        storage: &'a MockStorage,
    ) -> SchemaIngestContext<'a> {
        SchemaIngestContext {
            schema_repo: repo,
            storage,
            access_level_repo: &MockAccessLevelRepo,
            service_token_repo: &MockServiceTokenRepo,
            audit_repo: &crate::api::publication_audit::tests::AcceptAudit,
            legacy_token: Some("valid-token"),
        }
    }

    #[tokio::test]
    async fn test_ingest_schema_success() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        let request = make_schema_request("valid-token", "test-api", "1.0.0");

        let result = process_schema_ingest(&ingest_context(&repo, &storage), request).await;

        assert!(result.is_ok());
        let response = result.unwrap();
        assert_eq!(response.name, "test-api");
        assert_eq!(response.version, "1.0.0");
        assert!(response.s3_key.contains("schemas/test-api/1.0.0"));

        let schema = repo.find_by_name("test-api").await.unwrap().unwrap();
        assert_eq!(schema.schema_type, "openapi");
        assert_eq!(schema.service_owner, "payments");
        assert_eq!(schema.tags, vec!["payments".to_string()]);
        assert_eq!(schema.versions.len(), 1);
        assert_eq!(schema.versions[0].access_level, "public");
        assert!(!schema.versions[0].is_archived);
    }

    #[tokio::test]
    async fn test_reingest_in_another_format_deletes_the_old_object() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        let ctx = ingest_context(&repo, &storage);

        let mut yaml = make_schema_request("valid-token", "test-api", "1.0.0");
        yaml.content = "openapi: 3.0.0\npaths: {}".to_string();
        process_schema_ingest(&ctx, yaml).await.unwrap();

        // Same version, now JSON: the content moves to a `.json` key.
        let json = make_schema_request("valid-token", "test-api", "1.0.0");
        process_schema_ingest(&ctx, json).await.unwrap();

        let schema = repo.find_by_name("test-api").await.unwrap().unwrap();
        assert_eq!(schema.versions[0].s3_key, "schemas/test-api/1.0.0.json");
        let objects = storage.objects.lock().unwrap();
        assert!(objects.contains_key("schemas/test-api/1.0.0.json"));
        assert!(
            !objects.contains_key("schemas/test-api/1.0.0.yaml"),
            "no version points at the YAML object any more, so it must not be left behind"
        );
    }

    /// A body stored under an outdated extension is not re-uploaded when only
    /// metadata changes, so the version must keep pointing at that object.
    #[tokio::test]
    async fn test_metadata_only_change_keeps_the_stored_object() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        let ctx = ingest_context(&repo, &storage);

        let request = make_schema_request("valid-token", "test-api", "1.0.0");
        process_schema_ingest(&ctx, request).await.unwrap();
        // Simulate a key written by an older extension heuristic.
        let mut schema = repo.find_by_name("test-api").await.unwrap().unwrap();
        let body = storage
            .objects
            .lock()
            .unwrap()
            .remove("schemas/test-api/1.0.0.json")
            .unwrap();
        storage
            .objects
            .lock()
            .unwrap()
            .insert("schemas/test-api/1.0.0.yaml".to_string(), body);
        schema.versions[0].s3_key = "schemas/test-api/1.0.0.yaml".to_string();
        repo.create_or_update(schema).await.unwrap();

        let mut deprecated = make_schema_request("valid-token", "test-api", "1.0.0");
        deprecated.status = "deprecated".to_string();
        process_schema_ingest(&ctx, deprecated).await.unwrap();

        let schema = repo.find_by_name("test-api").await.unwrap().unwrap();
        assert_eq!(schema.versions[0].s3_key, "schemas/test-api/1.0.0.yaml");
        assert!(storage
            .objects
            .lock()
            .unwrap()
            .contains_key("schemas/test-api/1.0.0.yaml"));
    }

    #[tokio::test]
    async fn test_ingest_schema_invalid_token() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        let request = make_schema_request("wrong-token", "test-api", "1.0.0");

        let result = process_schema_ingest(&ingest_context(&repo, &storage), request).await;

        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Auth(msg) => assert!(msg.contains("Invalid service token")),
            other => panic!("Expected Auth error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_schema_invalid_type() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        let mut request = make_schema_request("valid-token", "test-api", "1.0.0");
        request.schema_type = "graphql".to_string();

        let result = process_schema_ingest(&ingest_context(&repo, &storage), request).await;

        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::BadRequest(msg) => assert!(msg.contains("Invalid schema type")),
            other => panic!("Expected BadRequest error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_schema_invalid_access_level() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        let mut request = make_schema_request("valid-token", "test-api", "1.0.0");
        request.access_level = "unknown".to_string();

        let result = process_schema_ingest(&ingest_context(&repo, &storage), request).await;

        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::BadRequest(msg) => assert!(msg.contains("Unknown access level")),
            other => panic!("Expected BadRequest error, got: {:?}", other),
        }
    }

    #[tokio::test]
    async fn test_ingest_schema_unchanged_short_circuits() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        let request = make_schema_request("valid-token", "test-api", "1.0.0");

        process_schema_ingest(&ingest_context(&repo, &storage), request.clone())
            .await
            .unwrap();
        let result = process_schema_ingest(&ingest_context(&repo, &storage), request)
            .await
            .unwrap();

        assert!(!result.changed);
    }

    #[tokio::test]
    async fn test_schema_sync_archives_missing_versions() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        process_schema_ingest(
            &ingest_context(&repo, &storage),
            make_schema_request("valid-token", "payments/api", "1.0.0"),
        )
        .await
        .unwrap();
        process_schema_ingest(
            &ingest_context(&repo, &storage),
            make_schema_request("valid-token", "payments/api", "2.0.0"),
        )
        .await
        .unwrap();

        let result = process_schema_sync(
            &repo,
            &MockServiceTokenRepo,
            Some("valid-token"),
            &crate::api::publication_audit::tests::AcceptAudit,
            SchemaSyncRequest {
                service_token: "valid-token".to_string(),
                schemas: vec![SchemaSyncEntry {
                    name: "payments/api".to_string(),
                    version: "2.0.0".to_string(),
                    content_hash: compute_schema_content_hash(
                        r#"{"openapi": "3.0.0", "info": {"title": "Test", "version": "1.0.0"}}"#,
                    ),
                    metadata_hash: Some(compute_schema_metadata_hash("stable", "public")),
                }],
                archive_missing: true,
            },
        )
        .await
        .unwrap();

        assert_eq!(result.to_archive, vec!["payments/api@1.0.0".to_string()]);
        let schema = repo.find_by_name("payments/api").await.unwrap().unwrap();
        assert!(
            schema
                .versions
                .iter()
                .find(|v| v.version == "1.0.0")
                .unwrap()
                .is_archived
        );
    }

    #[tokio::test]
    async fn test_list_schemas_filters_by_access_level() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        process_schema_ingest(
            &ingest_context(&repo, &storage),
            make_schema_request("valid-token", "public-api", "1.0.0"),
        )
        .await
        .unwrap();
        let mut internal = make_schema_request("valid-token", "internal-api", "1.0.0");
        internal.access_level = "internal".to_string();
        process_schema_ingest(&ingest_context(&repo, &storage), internal)
            .await
            .unwrap();

        let public_only = vec!["public".to_string()];
        let list = process_list_schemas(&repo, Some(&public_only))
            .await
            .unwrap();

        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "public-api");
    }

    #[tokio::test]
    async fn test_get_schema_content_respects_access_level() {
        let repo = MockSchemaRepo::new();
        let storage = MockStorage::new();
        let mut request = make_schema_request("valid-token", "internal-api", "1.0.0");
        request.access_level = "internal".to_string();
        process_schema_ingest(&ingest_context(&repo, &storage), request)
            .await
            .unwrap();

        let public_only = vec!["public".to_string()];
        let result = process_get_schema_content(
            &repo,
            &storage,
            "internal-api",
            "1.0.0",
            Some(&public_only),
        )
        .await;

        assert!(matches!(result, Err(AppError::NotFound(_))));
    }

    /// Shared wire vector with `cli/src/hash.rs::schema_metadata_hash_wire_vector`.
    /// If the canonical string format ever changes on one side, this test catches it.
    #[cfg(feature = "ssr")]
    #[test]
    fn schema_metadata_hash_wire_vector() {
        assert_eq!(
            compute_schema_metadata_hash("active", "internal"),
            "sha256:euK7yhXUhu3ACjYxviKr-mIkQAHKBUWkZ6Vkqsio09s",
            "schema metadata hash wire contract with CLI"
        );
    }

    #[cfg(feature = "ssr")]
    #[test]
    fn schema_content_extension_detects_format() {
        // Object-rooted JSON
        assert_eq!(schema_content_extension(r#"{"openapi":"3.0.0"}"#), "json");
        // Array-rooted JSON — was mis-stored as ".yaml" by the old `{` heuristic
        assert_eq!(schema_content_extension(r#"[{"a":1}]"#), "json");
        // BOM-prefixed JSON
        assert_eq!(
            schema_content_extension("\u{feff}{\"openapi\":\"3.0.0\"}"),
            "json"
        );
        // Genuine YAML
        assert_eq!(
            schema_content_extension("openapi: 3.0.0\npaths: {}"),
            "yaml"
        );
    }
}
