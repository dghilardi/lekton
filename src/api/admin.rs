//! Admin API endpoints.
//!
//! Catalog and user assignments share the access policy with Leptos.
//! Service tokens remain restricted to administrators.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::access::{change_level, change_user, AccessPolicy, LevelEdit};
use crate::app::AppState;
use crate::auth::authorization::Permission;
use crate::auth::extractor::RequiredAuthUser;
use crate::db::audit_repository::Channel;
use crate::db::auth_models::{AccessLevelEntity, User};
use crate::error::AppError;
use crate::server::users::AdminUserInfo;

// ── Guard helper ──────────────────────────────────────────────────────────────

/// Reject the request with 403 Forbidden if the caller is not an admin.
#[cfg(test)]
fn require_admin(user: &crate::auth::models::AuthenticatedUser) -> Result<(), AppError> {
    if user.is_admin {
        Ok(())
    } else {
        Err(AppError::Forbidden("Admin privileges required".into()))
    }
}

// ── Access-level management ───────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateAccessLevelRequest {
    pub name: String,
    pub label: String,
    pub description: String,
    #[serde(default)]
    pub inherits_from: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateAccessLevelRequest {
    pub label: String,
    pub description: String,
    #[serde(default)]
    pub inherits_from: Vec<String>,
}

/// `GET /api/v1/admin/access-levels`
pub async fn list_access_levels_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
) -> Result<Json<Vec<AccessLevelEntity>>, AppError> {
    let levels = AccessPolicy::load(&state, &user, Permission::UsersRead)
        .await?
        .levels;
    Ok(Json(levels))
}

/// `POST /api/v1/admin/access-levels`
pub async fn create_access_level_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Json(req): Json<CreateAccessLevelRequest>,
) -> Result<(StatusCode, Json<AccessLevelEntity>), AppError> {
    let level = change_level(
        &state,
        &user,
        Channel::Rest,
        req.name.trim().to_lowercase(),
        LevelEdit::Create(UpdateAccessLevelRequest {
            label: req.label,
            description: req.description,
            inherits_from: req.inherits_from,
        }),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(level)))
}

/// `PUT /api/v1/admin/access-levels/{name}`
pub async fn update_access_level_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Path(name): Path<String>,
    Json(req): Json<UpdateAccessLevelRequest>,
) -> Result<Json<AccessLevelEntity>, AppError> {
    let level = change_level(&state, &user, Channel::Rest, name, LevelEdit::Update(req)).await?;
    Ok(Json(level))
}

/// `DELETE /api/v1/admin/access-levels/{name}`
pub async fn delete_access_level_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Path(name): Path<String>,
) -> Result<StatusCode, AppError> {
    change_level(&state, &user, Channel::Rest, name, LevelEdit::Delete).await?;
    Ok(StatusCode::NO_CONTENT)
}

// ── User management ───────────────────────────────────────────────────────────

#[derive(Serialize)]
#[serde(untagged)]
pub enum UserView {
    Full(User),
    Access(AdminUserInfo),
}

impl UserView {
    fn new(user: User, admin: bool) -> Self {
        if admin {
            Self::Full(user)
        } else {
            Self::Access(AdminUserInfo::new(user, false))
        }
    }
}

/// `GET /api/v1/admin/users`
pub async fn list_users_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
) -> Result<Json<Vec<UserView>>, AppError> {
    let policy = AccessPolicy::load(&state, &user, Permission::UsersRead).await?;
    let users = state.user_repo.list_users().await?;
    Ok(Json(
        users
            .into_iter()
            .filter(|u| policy.admin || !u.is_admin)
            .map(|u| UserView::new(u, policy.admin))
            .collect(),
    ))
}

/// `GET /api/v1/admin/users/{user_id}`
pub async fn get_user_handler(
    State(state): State<AppState>,
    RequiredAuthUser(caller): RequiredAuthUser,
    Path(user_id): Path<String>,
) -> Result<Json<UserView>, AppError> {
    let policy = AccessPolicy::load(&state, &caller, Permission::UsersRead).await?;
    let user = state
        .user_repo
        .find_user_by_id(&user_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("User '{user_id}' not found")))?;
    if user.is_admin && !policy.admin {
        return Err(AppError::Forbidden("Cannot inspect administrator".into()));
    }
    Ok(Json(UserView::new(user, policy.admin)))
}

/// Request body for assigning access levels to a user.
#[derive(Debug, Deserialize)]
pub struct SetUserAccessLevelsRequest {
    /// Access levels explicitly assigned to this user.
    pub assigned_access_levels: Vec<String>,
    /// May create or update published documents.
    #[serde(default)]
    pub can_write: Option<bool>,
    /// May read draft documents.
    #[serde(default)]
    pub can_read_draft: Option<bool>,
    /// May create or update draft documents.
    #[serde(default)]
    pub can_write_draft: Option<bool>,
}

/// `PUT /api/v1/admin/users/{user_id}/access-levels`
///
/// Replaces the access-level assignment for a user and immediately recomputes
/// the effective (transitive) set through the inheritance DAG.
pub async fn set_user_access_levels_handler(
    State(state): State<AppState>,
    RequiredAuthUser(caller): RequiredAuthUser,
    Path(user_id): Path<String>,
    Json(req): Json<SetUserAccessLevelsRequest>,
) -> Result<Json<UserView>, AppError> {
    let (updated, admin) = change_user(&state, &caller, Channel::Rest, user_id, req).await?;
    Ok(Json(UserView::new(updated, admin)))
}

// ── Service token management ─────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreateServiceTokenRequest {
    pub name: String,
    pub allowed_scopes: Vec<String>,
    #[serde(default)]
    pub can_write: bool,
}

#[derive(Debug, Serialize)]
pub struct CreateServiceTokenResponse {
    pub id: String,
    pub name: String,
    /// The raw token value — returned only once, never stored or retrievable again.
    pub raw_token: String,
    pub allowed_scopes: Vec<String>,
    pub can_write: bool,
}

#[derive(Debug, Serialize)]
pub struct ServiceTokenSummary {
    pub id: String,
    pub name: String,
    pub allowed_scopes: Vec<String>,
    pub can_write: bool,
    pub created_by: String,
    pub created_at: chrono::DateTime<Utc>,
    pub last_used_at: Option<chrono::DateTime<Utc>>,
    pub is_active: bool,
}

/// Check the scopes of a service token about to be created.
///
/// Each one names at least its first level, so no new token covers everything.
/// Overlaps are refused only without the source registry: with it, a source
/// accepts just its own tokens, and may need several on the same paths.
pub(crate) async fn ensure_new_token_scopes(
    state: &AppState,
    scopes: &[String],
) -> Result<(), AppError> {
    if scopes.is_empty() {
        return Err(AppError::BadRequest(
            "At least one scope is required".into(),
        ));
    }
    for scope in scopes {
        let first_level = scope.split('/').next().unwrap_or_default().trim();
        if first_level.is_empty() || first_level.contains('*') {
            return Err(AppError::BadRequest(format!(
                "Scope '{scope}' must start with a specific first level, such as docs/*"
            )));
        }
    }
    if !state.features.sources
        && state
            .service_token_repo
            .check_scope_overlap(scopes, None)
            .await?
    {
        return Err(AppError::BadRequest(
            "Scopes overlap with an existing service token".into(),
        ));
    }
    Ok(())
}

/// `POST /api/v1/admin/service-tokens`
///
/// Creates a new scoped service token. Returns the raw token value once.
pub async fn create_service_token_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Json(req): Json<CreateServiceTokenRequest>,
) -> Result<(StatusCode, Json<CreateServiceTokenResponse>), AppError> {
    let writer = crate::api::credential_audit::CredentialWriter::new(
        &state,
        &user,
        crate::db::audit_repository::Channel::Rest,
    );
    // Record refusals before validating the request.
    writer
        .require_admin(crate::db::audit_repository::CredentialOperation::Create)
        .await?;

    let name = req.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::BadRequest("Token name cannot be empty".into()));
    }
    ensure_new_token_scopes(&state, &req.allowed_scopes).await?;

    // Generate raw token and hash it
    let raw_token = crate::auth::token_service::TokenService::generate_opaque_token();
    let token_hash = crate::auth::token_service::TokenService::hash_token(&raw_token);
    let id = uuid::Uuid::new_v4().to_string();

    let token = crate::db::service_token_models::ServiceToken {
        id: id.clone(),
        name: name.clone(),
        token_hash,
        allowed_scopes: req.allowed_scopes.clone(),
        token_type: "service".to_string(),
        user_id: None,
        can_write: req.can_write,
        access_levels: None,
        grants: None,
        created_by: user.user_id.clone(),
        created_at: Utc::now(),
        last_used_at: None,
        is_active: true,
    };

    writer.create(token).await?;

    Ok((
        StatusCode::CREATED,
        Json(CreateServiceTokenResponse {
            id,
            name,
            raw_token,
            allowed_scopes: req.allowed_scopes,
            can_write: req.can_write,
        }),
    ))
}

/// `GET /api/v1/admin/service-tokens`
pub async fn list_service_tokens_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
) -> Result<Json<Vec<ServiceTokenSummary>>, AppError> {
    crate::auth::guard::require_live_administrator(&state, &user).await?;

    let tokens = state.service_token_repo.list_all().await?;
    let summaries = tokens
        .into_iter()
        .map(|t| ServiceTokenSummary {
            id: t.id,
            name: t.name,
            allowed_scopes: t.allowed_scopes,
            can_write: t.can_write,
            created_by: t.created_by,
            created_at: t.created_at,
            last_used_at: t.last_used_at,
            is_active: t.is_active,
        })
        .collect();

    Ok(Json(summaries))
}

/// `DELETE /api/v1/admin/service-tokens/{id}`
pub async fn deactivate_service_token_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    crate::api::credential_audit::CredentialWriter::new(
        &state,
        &user,
        crate::db::audit_repository::Channel::Rest,
    )
    .set_active(&id, false, crate::api::credential_audit::Holder::Admin)
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::models::AuthenticatedUser;

    fn admin_user() -> AuthenticatedUser {
        AuthenticatedUser {
            user_id: "admin-1".to_string(),
            email: "admin@test.com".to_string(),
            name: Some("Admin".to_string()),
            is_admin: true,
        }
    }

    fn regular_user() -> AuthenticatedUser {
        AuthenticatedUser {
            user_id: "user-1".to_string(),
            email: "user@test.com".to_string(),
            name: None,
            is_admin: false,
        }
    }

    #[test]
    fn test_require_admin_allows_admin() {
        assert!(require_admin(&admin_user()).is_ok());
    }

    #[test]
    fn test_require_admin_rejects_regular_user() {
        let result = require_admin(&regular_user());
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::Forbidden(msg) => assert!(msg.contains("Admin")),
            other => panic!("expected Forbidden, got {other:?}"),
        }
    }
}
