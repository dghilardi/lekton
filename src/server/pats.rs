use leptos::prelude::*;
use serde::{Deserialize, Serialize};

#[cfg(feature = "ssr")]
use crate::api::credential_audit::{CredentialWriter, Holder};
#[cfg(feature = "ssr")]
use crate::app::AppState;
#[cfg(feature = "ssr")]
use crate::auth::guard::require_live_administrator;
#[cfg(feature = "ssr")]
use crate::db::audit_repository::Channel;
#[cfg(feature = "ssr")]
use crate::server::require_any_user;

/// Keep refusal messages, including the admin sentinel; hide storage errors.
#[cfg(feature = "ssr")]
fn credential_error(error: crate::error::AppError) -> ServerFnError {
    use crate::error::AppError;
    match error {
        AppError::Forbidden(message)
        | AppError::NotFound(message)
        | AppError::BadRequest(message) => ServerFnError::new(message),
        other => {
            tracing::error!(%other, "Credential operation failed");
            ServerFnError::new("Unable to update the token")
        }
    }
}

use crate::auth::authorization::Grant;

/// What a bounded PAT may do, always within its owner's current rights.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq)]
pub struct PatLimits {
    /// Administrative grants. Empty means none.
    #[serde(default)]
    pub grants: Vec<Grant>,
    /// Readable access levels. Omit to read what the owner reads.
    #[serde(default)]
    pub access_levels: Option<Vec<String>>,
    /// May create or update documents.
    #[serde(default)]
    pub can_write: bool,
}

#[cfg(feature = "ssr")]
impl PatLimits {
    pub fn of(t: &crate::db::service_token_models::ServiceToken) -> Option<Self> {
        t.grants.as_ref().map(|grants| Self {
            grants: grants.clone(),
            access_levels: t.access_levels.clone(),
            can_write: t.can_write,
        })
    }
}

/// What the caller can put in a token's limits: limits beyond the owner's
/// rights would grant nothing, so they are not offered.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct PatLimitOptions {
    pub grants: Vec<Grant>,
    pub access_levels: Vec<String>,
    pub can_write: bool,
    /// Tokens without limits may still be created.
    pub unlimited: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatInfo {
    pub id: String,
    pub name: String,
    pub is_active: bool,
    pub created_at: String,
    pub last_used_at: Option<String>,
    /// `None` for a legacy token with all of its owner's rights.
    pub limits: Option<PatLimits>,
    /// Without limits while such tokens are disabled: it no longer works.
    pub blocked: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CreatePatResult {
    pub id: String,
    pub name: String,
    pub raw_token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdminPatInfo {
    pub id: String,
    pub name: String,
    pub is_active: bool,
    pub user_id: Option<String>,
    pub user_email: Option<String>,
    pub created_at: String,
    pub last_used_at: Option<String>,
    /// `None` for a legacy token: its owner's rights, or full admin.
    pub limits: Option<PatLimits>,
    /// Without limits while such tokens are disabled: it no longer works.
    pub blocked: bool,
}

/// The most a Super Admin can put in a token: every global role MCP uses and
/// every non-system level. Tokens never act as administrators.
#[cfg(feature = "ssr")]
pub(crate) fn admin_limit_options(
    levels: Vec<crate::db::auth_models::AccessLevelEntity>,
) -> PatLimitOptions {
    use crate::auth::authorization::{Role, Scope};
    let roles = [
        Role::ContentManager,
        Role::SourceMaintainer,
        Role::FeedbackManager,
        Role::PlatformOperator,
        Role::Auditor,
    ];
    PatLimitOptions {
        grants: roles
            .into_iter()
            .map(|role| Grant {
                role,
                scope: Scope::Global,
                expires_at: None,
            })
            .collect(),
        access_levels: levels
            .into_iter()
            .filter(|l| !l.is_system)
            .map(|l| l.name)
            .collect(),
        can_write: true,
        unlimited: false,
    }
}

/// The grants a user can put in a token: current ones that MCP uses.
#[cfg(feature = "ssr")]
pub(crate) fn delegable_grants(
    grants: Vec<Grant>,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<Grant> {
    use crate::auth::authorization::Role;
    grants
        .into_iter()
        // MCP has no access management, so Access Administrator grants do nothing.
        .filter(|g| {
            g.role != Role::AccessAdministrator
                && g.role.supports(&g.scope)
                && g.expires_at.is_none_or(|end| now < end)
        })
        .collect()
}

/// For a machine token (`machine`, Super Admins only) or the caller's own:
/// every global role and level for a Super Admin, otherwise the caller's
/// current grants and levels.
#[server(PatLimitOptionsFor, "/api")]
pub async fn pat_limit_options(machine: bool) -> Result<PatLimitOptions, ServerFnError> {
    use crate::auth::guard::is_live_administrator;

    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;
    let admin = is_live_administrator(state.user_repo.as_ref(), state.demo_mode, &user)
        .await
        .map_err(credential_error)?;
    if machine && !admin {
        return Err(ServerFnError::new("Admin privileges required"));
    }
    if admin {
        let levels = state
            .access_level_repo
            .list_all()
            .await
            .map_err(credential_error)?;
        return Ok(PatLimitOptions {
            unlimited: state.allow_unlimited_pats,
            ..admin_limit_options(levels)
        });
    }
    let grants = delegable_grants(
        state
            .role_repo
            .for_user(&user.user_id)
            .await
            .map_err(credential_error)?
            .grants,
        chrono::Utc::now(),
    );
    let owner = state
        .user_repo
        .find_user_by_id(&user.user_id)
        .await
        .map_err(credential_error)?;
    Ok(PatLimitOptions {
        grants,
        access_levels: owner
            .as_ref()
            .map(|u| u.effective_access_levels.clone())
            .unwrap_or_default(),
        can_write: owner.is_some_and(|u| u.can_write),
        unlimited: state.allow_unlimited_pats,
    })
}

#[server(ListUserPats, "/api")]
pub async fn list_user_pats() -> Result<Vec<PatInfo>, ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;

    let tokens = state
        .service_token_repo
        .list_by_user_id(&user.user_id)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    Ok(tokens
        .into_iter()
        .map(|t| PatInfo {
            blocked: t.grants.is_none() && !state.allow_unlimited_pats,
            last_used_at: t
                .last_used_at
                .map(|d| d.format("%Y-%m-%d %H:%M").to_string()),
            limits: PatLimits::of(&t),
            id: t.id,
            name: t.name,
            is_active: t.is_active,
            created_at: t.created_at.format("%Y-%m-%d %H:%M").to_string(),
        })
        .collect())
}

#[server(name = CreateUserPat, prefix = "/api", input = server_fn::codec::Json)]
pub async fn create_user_pat(
    name: String,
    limits: Option<PatLimits>,
) -> Result<CreatePatResult, ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;
    let (token, raw_token) = crate::api::pat::new_pat(
        Some(user.user_id.clone()),
        &user.user_id,
        &name,
        limits,
        state.allow_unlimited_pats,
    )
    .map_err(credential_error)?;
    let (id, name) = (token.id.clone(), token.name.clone());

    CredentialWriter::new(&state, &user, Channel::Web)
        .create(token)
        .await
        .map_err(credential_error)?;

    Ok(CreatePatResult {
        id,
        name,
        raw_token,
    })
}

#[server(ToggleUserPat, "/api")]
pub async fn toggle_user_pat(id: String, active: bool) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;

    CredentialWriter::new(&state, &user, Channel::Web)
        .set_active(&id, active, Holder::Owner)
        .await
        .map_err(credential_error)
}

#[server(DeleteUserPat, "/api")]
pub async fn delete_user_pat(id: String) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;

    CredentialWriter::new(&state, &user, Channel::Web)
        .delete_own(&id)
        .await
        .map_err(credential_error)
}

#[server(AdminListPats, "/api")]
pub async fn admin_list_pats(
    page: u64,
    per_page: u64,
) -> Result<(Vec<AdminPatInfo>, u64), ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;
    require_live_administrator(&state, &user)
        .await
        .map_err(credential_error)?;

    let per_page = per_page.clamp(1, 100);
    let (tokens, total) = state
        .service_token_repo
        .list_pats_paginated(page, per_page)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;

    let mut email_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for token in &tokens {
        if let Some(uid) = &token.user_id {
            if !email_map.contains_key(uid) {
                if let Ok(Some(u)) = state.user_repo.find_user_by_id(uid).await {
                    email_map.insert(uid.clone(), u.email);
                }
            }
        }
    }

    let items = tokens
        .into_iter()
        .map(|t| {
            let email = t
                .user_id
                .as_ref()
                .and_then(|uid| email_map.get(uid).cloned());
            AdminPatInfo {
                blocked: t.grants.is_none() && !state.allow_unlimited_pats,
                limits: PatLimits::of(&t),
                id: t.id,
                name: t.name,
                is_active: t.is_active,
                user_id: t.user_id,
                user_email: email,
                created_at: t.created_at.format("%Y-%m-%d %H:%M").to_string(),
                last_used_at: t
                    .last_used_at
                    .map(|d| d.format("%Y-%m-%d %H:%M").to_string()),
            }
        })
        .collect();

    Ok((items, total))
}

#[server(name = CreateMachinePat, prefix = "/api", input = server_fn::codec::Json)]
pub async fn create_machine_pat(
    name: String,
    limits: Option<PatLimits>,
) -> Result<CreatePatResult, ServerFnError> {
    let state = expect_context::<AppState>();
    let admin = require_any_user(&state).await?;
    let writer = CredentialWriter::new(&state, &admin, Channel::Web);
    writer
        .require_admin(crate::db::audit_repository::CredentialOperation::Create)
        .await
        .map_err(credential_error)?;

    // A user-less PAT survives its creator being demoted or removed. Without
    // limits it is full admin; a leak exposes the whole corpus.
    let (token, raw_token) = crate::api::pat::new_pat(
        None,
        &admin.user_id,
        &name,
        limits,
        state.allow_unlimited_pats,
    )
    .map_err(credential_error)?;
    let (id, name) = (token.id.clone(), token.name.clone());

    writer.create(token).await.map_err(credential_error)?;

    Ok(CreatePatResult {
        id,
        name,
        raw_token,
    })
}

#[server(AdminTogglePat, "/api")]
pub async fn admin_toggle_pat(id: String, active: bool) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;

    CredentialWriter::new(&state, &user, Channel::Web)
        .set_active(&id, active, Holder::AdminPat)
        .await
        .map_err(credential_error)
}
