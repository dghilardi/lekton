use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::app::AppState;
#[cfg(feature = "ssr")]
use crate::auth::{
    authorization::{Permission, Scope},
    guard::{Authority, PermissionGuard},
};
#[cfg(feature = "ssr")]
use crate::db::service_token_models::ServiceToken;
#[cfg(feature = "ssr")]
use crate::error::AppError;
#[cfg(feature = "ssr")]
use crate::server::{require_any_user, sources::source_error};

/// A service token as shown to whoever manages a source: never its scopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceToken {
    pub id: String,
    pub name: String,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceTokenChoices {
    /// Tokens that may publish the source.
    pub bound: Vec<SourceToken>,
    /// Other tokens that could be added.
    pub available: Vec<SourceToken>,
}

#[server(GetSourceTokens, "/api")]
pub async fn get_source_tokens(id: String) -> Result<SourceTokenChoices, ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;
    async {
        let authority = authorize(&state, &user, &id).await?;
        let bound = state.source_token_repo.find(&id).await?;
        let tokens = state.service_token_repo.list_all().await?;
        let show = |token: &ServiceToken| SourceToken {
            id: token.id.clone(),
            name: token.name.clone(),
            is_active: token.is_active,
        };
        let eligible = eligible(&state, authority, &id, &tokens).await?;
        Ok(SourceTokenChoices {
            bound: tokens
                .iter()
                .filter(|t| bound.contains(&t.id))
                .map(show)
                .collect(),
            available: eligible
                .into_iter()
                .filter(|t| !bound.contains(&t.id))
                .map(show)
                .collect(),
        })
    }
    .await
    .map_err(source_error)
}

/// Let a service token publish the source, alongside those already allowed.
#[server(AddSourceToken, "/api")]
pub async fn add_source_token(id: String, token_id: String) -> Result<(), ServerFnError> {
    write(id, token_id, true).await
}

/// Stop a service token from publishing the source.
#[server(RemoveSourceToken, "/api")]
pub async fn remove_source_token(id: String, token_id: String) -> Result<(), ServerFnError> {
    write(id, token_id, false).await
}

#[cfg(feature = "ssr")]
async fn authorize(
    state: &AppState,
    user: &crate::auth::models::AuthenticatedUser,
    id: &str,
) -> Result<Authority, AppError> {
    let scope = Scope::Source(id.to_owned());
    if !state.features.sources || !scope.is_well_formed() {
        return Err(AppError::Forbidden("Source unavailable".into()));
    }
    let (authority, access) = PermissionGuard::from_state(state)
        .source_access(user, Permission::SourcesManage)
        .await?;
    if !access.allows(&scope) {
        return Err(AppError::Forbidden("Source unavailable".into()));
    }
    Ok(authority)
}

/// Active, writable service tokens that can write at least one page of the
/// source. Only a Super Admin may prepare a source that has no pages yet.
#[cfg(feature = "ssr")]
async fn eligible<'a>(
    state: &AppState,
    authority: Authority,
    id: &str,
    tokens: &'a [ServiceToken],
) -> Result<Vec<&'a ServiceToken>, AppError> {
    let pages = state.document_repo.find_all_by_source_id(id).await?;
    let unpublished = pages.is_empty() && authority == Authority::Administrator;
    Ok(tokens
        .iter()
        .filter(|t| !t.is_pat() && t.is_active && t.can_write)
        .filter(|t| {
            unpublished
                || pages
                    .iter()
                    .any(|p| crate::api::sync::scope_matches_any(&p.slug, &t.allowed_scopes))
        })
        .collect())
}

#[cfg(feature = "ssr")]
async fn write(id: String, token_id: String, add: bool) -> Result<(), ServerFnError> {
    use crate::api::source_audit::SourceAudit;
    use crate::db::audit_repository::SourceOperation;

    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;
    let mut audit = SourceAudit::new(
        state.audit_repo.as_ref(),
        &user.user_id,
        if add {
            SourceOperation::AddToken
        } else {
            SourceOperation::RemoveToken
        },
    );
    let result = async {
        let authority = authorize(&state, &user, &id).await?;
        audit.target(&id);
        let repo = &state.source_token_repo;
        if add {
            let tokens = state.service_token_repo.list_all().await?;
            if !eligible(&state, authority, &id, &tokens)
                .await?
                .iter()
                .any(|t| t.id == token_id)
            {
                return Err(AppError::BadRequest(
                    "Choose an active service token that can write pages of this source".into(),
                ));
            }
        } else if !repo.find(&id).await?.contains(&token_id) {
            return Err(AppError::BadRequest(
                "This token does not publish the source".into(),
            ));
        }
        // Only now is the ID known to be a token's, and safe to record.
        audit.token(&token_id);
        audit.request().await?;
        if add {
            repo.add(&id, &token_id).await
        } else {
            repo.remove(&id, &token_id).await
        }
    }
    .await;
    audit
        .finish(crate::server::sources::audit_outcome(&result))
        .await;
    result.map_err(source_error)
}
