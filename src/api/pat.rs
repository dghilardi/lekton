//! Personal Access Token (PAT) API endpoints.
//!
//! | Method | Path                          | Auth     | Description                        |
//! |--------|-------------------------------|----------|------------------------------------|
//! | GET    | `/api/v1/user/pats`           | User     | List caller's PATs                 |
//! | POST   | `/api/v1/user/pats`           | User     | Create a new PAT (token shown once)|
//! | PATCH  | `/api/v1/user/pats/{id}`      | User     | Toggle active/inactive (own token) |
//! | DELETE | `/api/v1/user/pats/{id}`      | User     | Permanently delete (own token)     |
//! | GET    | `/api/v1/admin/pats`          | Admin    | List all PATs, paginated           |
//! | PATCH  | `/api/v1/admin/pats/{id}`     | Admin    | Toggle any PAT active/inactive     |
//!
//! A PAT created with `limits` is bounded: on MCP it holds at most the listed
//! grants and levels, and never more than its owner holds at each request.
//! Without `limits` it keeps the legacy behaviour (the owner's full rights).

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

pub use crate::api::credential_audit::limit_unlimited_pats;
use crate::api::credential_audit::{CredentialWriter, Holder};
use crate::app::AppState;
use crate::auth::extractor::RequiredAuthUser;
use crate::auth::token_service::TokenService;
use crate::db::audit_repository::Channel;
use crate::db::service_token_models::ServiceToken;
use crate::error::AppError;
pub use crate::server::pats::PatLimits;

// ── Request / Response types ──────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
pub struct CreatePatRequest {
    /// Human-readable name for the token. Must be unique.
    pub name: String,
    /// Bound the token. Omit to inherit all of the owner's current rights.
    #[serde(default)]
    pub limits: Option<PatLimits>,
}

#[derive(Debug, Serialize)]
pub struct CreatePatResponse {
    pub id: String,
    pub name: String,
    /// Raw token value — only returned once, never stored.
    pub raw_token: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize)]
pub struct PatSummary {
    pub id: String,
    pub name: String,
    pub is_active: bool,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
    /// `None` for a legacy PAT that inherits all of its owner's rights.
    pub limits: Option<PatLimits>,
}

#[derive(Debug, Serialize)]
pub struct AdminPatSummary {
    pub id: String,
    pub name: String,
    pub is_active: bool,
    /// `None` for admin-PATs without a linked user.
    pub user_id: Option<String>,
    /// Resolved from `user_id`; `None` for admin-PATs.
    pub user_email: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize)]
pub struct PaginatedPatResponse {
    pub items: Vec<AdminPatSummary>,
    pub total: u64,
    pub page: u64,
    pub per_page: u64,
}

#[derive(Debug, Deserialize)]
pub struct PaginationParams {
    #[serde(default = "default_page")]
    pub page: u64,
    #[serde(default = "default_per_page")]
    pub per_page: u64,
}

fn default_page() -> u64 {
    1
}
fn default_per_page() -> u64 {
    20
}

#[derive(Debug, Deserialize)]
pub struct TogglePatRequest {
    pub active: bool,
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// A new PAT and its raw value. `owner: None` is a machine PAT, which is
/// full admin without `limits`. Validates the name and the limit grants, and
/// refuses a token without limits unless `allow_unlimited`. Called through
/// [`CredentialWriter::create_pat`], which records the refusals.
pub(crate) fn new_pat(
    owner: Option<String>,
    created_by: &str,
    name: &str,
    limits: Option<PatLimits>,
    allow_unlimited: bool,
) -> Result<(ServiceToken, String), AppError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Token name cannot be empty".into()));
    }
    match &limits {
        Some(limits) => crate::api::roles::validate_grants(&limits.grants, &[])?,
        None if !allow_unlimited => {
            return Err(AppError::BadRequest(
                "Tokens without limits are disabled; choose the token's limits".into(),
            ))
        }
        None => {}
    }
    let raw_token = TokenService::generate_opaque_token();
    let machine = owner.is_none();
    let token = ServiceToken {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.to_string(),
        token_hash: TokenService::hash_token(&raw_token),
        allowed_scopes: vec![],
        token_type: "pat".to_string(),
        user_id: owner,
        can_write: limits.as_ref().map_or(machine, |l| l.can_write),
        access_levels: limits.as_ref().and_then(|l| l.access_levels.clone()),
        grants: limits.map(|l| l.grants),
        created_by: created_by.to_string(),
        created_at: Utc::now(),
        last_used_at: None,
        is_active: true,
    };
    Ok((token, raw_token))
}

fn to_pat_summary(t: &ServiceToken) -> PatSummary {
    PatSummary {
        id: t.id.clone(),
        name: t.name.clone(),
        is_active: t.is_active,
        created_at: t.created_at,
        last_used_at: t.last_used_at,
        limits: PatLimits::of(t),
    }
}

// ── User endpoints ────────────────────────────────────────────────────────────

/// `GET /api/v1/user/pats` — list the caller's PATs.
pub async fn list_user_pats_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
) -> Result<Json<Vec<PatSummary>>, AppError> {
    let tokens = state
        .service_token_repo
        .list_by_user_id(&user.user_id)
        .await?;
    Ok(Json(tokens.iter().map(to_pat_summary).collect()))
}

/// `POST /api/v1/user/pats` — create a new PAT for the caller.
pub async fn create_user_pat_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Json(req): Json<CreatePatRequest>,
) -> Result<(StatusCode, Json<CreatePatResponse>), AppError> {
    let (token, raw_token) = CredentialWriter::new(&state, &user, Channel::Rest)
        .create_pat(
            Some(user.user_id.clone()),
            &req.name,
            req.limits,
            state.allow_unlimited_pats,
        )
        .await?;

    Ok((
        StatusCode::CREATED,
        Json(CreatePatResponse {
            id: token.id,
            name: token.name,
            raw_token,
            created_at: token.created_at,
        }),
    ))
}

/// `PATCH /api/v1/user/pats/{id}` — toggle a PAT active/inactive (own tokens only).
pub async fn toggle_user_pat_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Path(id): Path<String>,
    Json(req): Json<TogglePatRequest>,
) -> Result<StatusCode, AppError> {
    CredentialWriter::new(&state, &user, Channel::Rest)
        .set_active(&id, req.active, Holder::Owner)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /api/v1/user/pats/{id}` — permanently delete a PAT (own tokens only).
pub async fn delete_user_pat_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Path(id): Path<String>,
) -> Result<StatusCode, AppError> {
    CredentialWriter::new(&state, &user, Channel::Rest)
        .delete_own(&id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

// ── Admin endpoints ───────────────────────────────────────────────────────────

/// `GET /api/v1/admin/pats` — paginated list of all PATs with resolved user emails.
pub async fn admin_list_pats_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Query(params): Query<PaginationParams>,
) -> Result<Json<PaginatedPatResponse>, AppError> {
    crate::auth::guard::require_live_administrator(&state, &user).await?;

    let per_page = params.per_page.clamp(1, 100);
    let (tokens, total) = state
        .service_token_repo
        .list_pats_paginated(params.page, per_page)
        .await?;

    // Resolve user emails: collect unique user_ids, batch-fetch users
    let user_ids: Vec<&str> = tokens
        .iter()
        .filter_map(|t| t.user_id.as_deref())
        .collect::<std::collections::HashSet<_>>()
        .into_iter()
        .collect();

    let mut email_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for uid in user_ids {
        if let Ok(Some(u)) = state.user_repo.find_user_by_id(uid).await {
            email_map.insert(u.id, u.email);
        }
    }

    let items = tokens
        .iter()
        .map(|t| AdminPatSummary {
            id: t.id.clone(),
            name: t.name.clone(),
            is_active: t.is_active,
            user_id: t.user_id.clone(),
            user_email: t
                .user_id
                .as_ref()
                .and_then(|uid| email_map.get(uid).cloned()),
            created_at: t.created_at,
            last_used_at: t.last_used_at,
        })
        .collect();

    Ok(Json(PaginatedPatResponse {
        items,
        total,
        page: params.page,
        per_page,
    }))
}

/// `PATCH /api/v1/admin/pats/{id}` — toggle any PAT active/inactive.
pub async fn admin_toggle_pat_handler(
    State(state): State<AppState>,
    RequiredAuthUser(user): RequiredAuthUser,
    Path(id): Path<String>,
    Json(req): Json<TogglePatRequest>,
) -> Result<StatusCode, AppError> {
    CredentialWriter::new(&state, &user, Channel::Rest)
        .set_active(&id, req.active, Holder::AdminPat)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod new_pat_tests {
    use super::*;
    use crate::auth::authorization::{Role, Scope};

    #[test]
    fn machine_tokens_without_limits_stay_full_admin_and_limits_are_copied() {
        let (machine, raw) = new_pat(None, "root", " agent ", None, true).unwrap();
        assert_eq!(machine.name, "agent");
        assert_eq!(machine.token_hash, TokenService::hash_token(&raw));
        assert!(machine.can_write && machine.grants.is_none() && machine.access_levels.is_none());

        let (own, _) = new_pat(Some("alice".into()), "alice", "laptop", None, true).unwrap();
        assert!(!own.can_write && own.grants.is_none());

        let grant = |role, scope| crate::auth::authorization::Grant {
            role,
            scope,
            expires_at: None,
        };
        let limits = PatLimits {
            grants: vec![grant(Role::FeedbackManager, Scope::Global)],
            access_levels: Some(vec!["internal".into()]),
            can_write: false,
        };
        let (bounded, _) = new_pat(None, "root", "agent", Some(limits.clone()), false).unwrap();
        assert_eq!(PatLimits::of(&bounded), Some(limits));

        assert!(new_pat(None, "root", "  ", None, true).is_err());
        let bad = PatLimits {
            grants: vec![grant(Role::PlatformOperator, Scope::Source("a".into()))],
            ..PatLimits::default()
        };
        assert!(matches!(
            new_pat(None, "root", "agent", Some(bad), true),
            Err(AppError::BadRequest(_))
        ));
        assert!(matches!(
            new_pat(Some("alice".into()), "alice", "laptop", None, false),
            Err(AppError::BadRequest(_))
        ));
    }
}
