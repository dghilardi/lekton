use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::app::AppState;
#[cfg(feature = "ssr")]
use crate::auth::authorization::{Permission, Scope};

#[cfg(feature = "ssr")]
async fn require_reindex(
    state: &AppState,
    permission: Permission,
) -> Result<crate::auth::guard::Authority, ServerFnError> {
    let user = crate::server::require_any_user(state).await?;
    crate::auth::guard::require_permission(state, &user, permission, &Scope::Global)
        .await
        .map_err(|err| match err {
            crate::error::AppError::Forbidden(_) => ServerFnError::new("Insufficient permissions"),
            _ => {
                tracing::error!(%err, "Reindex authorization failed");
                ServerFnError::new("Unable to check reindex permissions")
            }
        })
}

/// Status of a background reindex job reported to the admin UI.
///
/// Beyond `is_running`/`progress`, it carries the per-run `failed`/`skipped`
/// counts and `last_error` so a completed run at 100% is no longer
/// indistinguishable from a partial one.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ReindexStatus {
    pub is_running: bool,
    pub progress: u32,
    pub failed: u32,
    pub skipped: u32,
    pub last_error: Option<String>,
    pub enabled: bool,
}

#[server(GetRagReindexStatus, "/api")]
pub async fn get_rag_reindex_status() -> Result<ReindexStatus, ServerFnError> {
    use std::sync::atomic::Ordering;
    let state = expect_context::<AppState>();
    let authority = require_reindex(&state, Permission::RagReindex).await?;
    let enabled = state.rag_service.is_some();
    Ok(match &state.reindex_state {
        Some(reindex) => {
            let (failed, skipped, last_error) = reindex.outcome.snapshot();
            let last_error = authority.reindex_error(last_error);
            ReindexStatus {
                is_running: reindex.is_running.load(Ordering::Acquire),
                progress: reindex.progress.load(Ordering::Relaxed),
                failed,
                skipped,
                last_error,
                enabled,
            }
        }
        None => ReindexStatus {
            enabled,
            ..Default::default()
        },
    })
}

#[server(TriggerRagReindex, "/api")]
pub async fn trigger_rag_reindex() -> Result<String, ServerFnError> {
    use std::sync::atomic::Ordering;
    let state = expect_context::<AppState>();
    require_reindex(&state, Permission::RagReindex).await?;

    let rag = state
        .rag_service
        .as_ref()
        .ok_or_else(|| ServerFnError::new("RAG is not enabled"))?;

    let reindex = state
        .reindex_state
        .as_ref()
        .ok_or_else(|| ServerFnError::new("Reindex state not available"))?;

    if reindex
        .is_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ServerFnError::new("Re-index is already in progress"));
    }

    let reindex_clone = reindex.clone();
    let document_repo = state.document_repo.clone();
    let storage = state.storage_client.clone();
    let rag_clone = rag.clone();
    let asset_repo = state.asset_repo.clone();
    let attachment_service = state.attachment_service.clone();
    let search = state.search_service.clone();

    tokio::spawn(async move {
        crate::rag::reindex::run_reindex(
            reindex_clone,
            document_repo,
            storage,
            rag_clone,
            asset_repo,
            attachment_service,
            search,
        )
        .await;
    });

    Ok("Re-index started".to_string())
}

#[server(TriggerRagReindexFailed, "/api")]
pub async fn trigger_rag_reindex_failed() -> Result<String, ServerFnError> {
    use std::sync::atomic::Ordering;
    let state = expect_context::<AppState>();
    require_reindex(&state, Permission::RagReindex).await?;

    let rag = state
        .rag_service
        .as_ref()
        .ok_or_else(|| ServerFnError::new("RAG is not enabled"))?;

    let reindex = state
        .reindex_state
        .as_ref()
        .ok_or_else(|| ServerFnError::new("Reindex state not available"))?;

    if reindex
        .is_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ServerFnError::new("Re-index is already in progress"));
    }

    let reindex_clone = reindex.clone();
    let document_repo = state.document_repo.clone();
    let storage = state.storage_client.clone();
    let rag_clone = rag.clone();
    let asset_repo = state.asset_repo.clone();
    let attachment_service = state.attachment_service.clone();
    let search = state.search_service.clone();

    tokio::spawn(async move {
        crate::rag::reindex::run_reindex_failed(
            reindex_clone,
            document_repo,
            storage,
            rag_clone,
            asset_repo,
            attachment_service,
            search,
        )
        .await;
    });

    Ok("Retry of failed items started".to_string())
}

#[server(GetSearchReindexStatus, "/api")]
pub async fn get_search_reindex_status() -> Result<ReindexStatus, ServerFnError> {
    use std::sync::atomic::Ordering;
    let state = expect_context::<AppState>();
    let authority = require_reindex(&state, Permission::SearchReindex).await?;
    let enabled = state.search_service.is_some();
    Ok(match &state.search_reindex_state {
        Some(reindex) => {
            let (failed, skipped, last_error) = reindex.outcome.snapshot();
            let last_error = authority.reindex_error(last_error);
            ReindexStatus {
                is_running: reindex.is_running.load(Ordering::Acquire),
                progress: reindex.progress.load(Ordering::Relaxed),
                failed,
                skipped,
                last_error,
                enabled,
            }
        }
        None => ReindexStatus {
            enabled,
            ..Default::default()
        },
    })
}

#[server(TriggerSearchReindex, "/api")]
pub async fn trigger_search_reindex() -> Result<String, ServerFnError> {
    use std::sync::atomic::Ordering;
    let state = expect_context::<AppState>();
    require_reindex(&state, Permission::SearchReindex).await?;

    let search = state
        .search_service
        .as_ref()
        .ok_or_else(|| ServerFnError::new("Search is not enabled"))?;

    let reindex = state
        .search_reindex_state
        .as_ref()
        .ok_or_else(|| ServerFnError::new("Search reindex state not available"))?;

    if reindex
        .is_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ServerFnError::new("Search re-index is already in progress"));
    }

    let reindex_clone = reindex.clone();
    let document_repo = state.document_repo.clone();
    let storage = state.storage_client.clone();
    let search_clone = search.clone();
    let asset_repo = state.asset_repo.clone();
    let attachment_search = state.attachment_search_service.clone();
    let rag = state.rag_service.clone();

    tokio::spawn(async move {
        crate::search::reindex::run_reindex(
            reindex_clone,
            document_repo,
            storage,
            search_clone,
            asset_repo,
            attachment_search,
            rag,
        )
        .await;
    });

    Ok("Search re-index started".to_string())
}

#[server(GetSchemaEndpointReindexStatus, "/api")]
pub async fn get_schema_endpoint_reindex_status() -> Result<ReindexStatus, ServerFnError> {
    use std::sync::atomic::Ordering;
    let state = expect_context::<AppState>();
    let authority = require_reindex(&state, Permission::SchemasReindex).await?;
    if !state.features.schema_registry {
        return Ok(ReindexStatus {
            enabled: false,
            ..Default::default()
        });
    }
    let reindex = &state.schema_endpoint_reindex_state;
    let (failed, skipped, last_error) = reindex.outcome.snapshot();
    let last_error = authority.reindex_error(last_error);
    Ok(ReindexStatus {
        is_running: reindex.is_running.load(Ordering::Acquire),
        progress: reindex.progress.load(Ordering::Relaxed),
        failed,
        skipped,
        last_error,
        enabled: true,
    })
}

#[server(TriggerSchemaEndpointReindex, "/api")]
pub async fn trigger_schema_endpoint_reindex() -> Result<String, ServerFnError> {
    use std::sync::atomic::Ordering;
    let state = expect_context::<AppState>();
    require_reindex(&state, Permission::SchemasReindex).await?;
    if !state.features.schema_registry {
        return Err(ServerFnError::new("Schema registry is not enabled"));
    }

    if state
        .schema_endpoint_reindex_state
        .is_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ServerFnError::new(
            "Schema endpoint re-index is already in progress",
        ));
    }

    let reindex = state.schema_endpoint_reindex_state.clone();
    let schema_repo = state.schema_repo.clone();
    let storage = state.storage_client.clone();

    tokio::spawn(async move {
        crate::schema::reindex::run_schema_endpoint_reindex(reindex, schema_repo, storage).await;
    });

    Ok("Schema endpoint re-index started".to_string())
}
