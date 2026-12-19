//! PAT (Personal Access Token) authentication middleware for the MCP endpoint.
//!
//! Validates `Authorization: Bearer <token>` headers against the service-token
//! repository. Only tokens with `token_type = "pat"` and `is_active = true` are
//! accepted. On success, the middleware resolves the linked user's permissions
//! and injects a [`UserContext`] into the request extensions so that downstream
//! handlers can enforce access-level filtering.
//!
//! ## User-less PAT (no user_id)
//!
//! A PAT with `user_id = None` is a machine token not tied to a user account
//! (e.g. for machine-to-machine integrations). Its access is bounded by the
//! token's optional `access_levels`:
//!
//! - `Some(levels)` — a scoped, non-admin context limited to `levels`, with
//!   `can_write` taken from the token.
//! - `None` — full admin (historical behaviour). Provision such tokens
//!   sparingly: a leaked one exposes the entire corpus.

use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderMap, Request, StatusCode},
    middleware::Next,
    response::Response,
};

use crate::auth::models::{AuthenticatedUser, UserContext};
use crate::auth::token_service::TokenService;
use crate::db::service_token_repository::ServiceTokenRepository;
use crate::db::user_repository::UserRepository;

/// Shared state needed by the PAT auth middleware.
#[derive(Clone)]
pub struct McpAuthState {
    pub service_token_repo: Arc<dyn ServiceTokenRepository>,
    pub user_repo: Arc<dyn UserRepository>,
}

/// Axum middleware that validates a PAT bearer token and injects [`UserContext`].
pub async fn pat_auth_middleware(
    State(auth): State<McpAuthState>,
    headers: HeaderMap,
    mut request: Request<axum::body::Body>,
    next: Next,
) -> Result<Response, StatusCode> {
    let raw_token = extract_bearer(&headers).ok_or(StatusCode::UNAUTHORIZED)?;

    let token_hash = TokenService::hash_token(raw_token);

    let token = auth
        .service_token_repo
        .find_by_hash(&token_hash)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .ok_or(StatusCode::UNAUTHORIZED)?;

    if !token.is_active || !token.is_pat() {
        return Err(StatusCode::UNAUTHORIZED);
    }

    // Update last_used_at (fire-and-forget — don't block the request)
    let repo = auth.service_token_repo.clone();
    let token_id = token.id.clone();
    tokio::spawn(async move {
        let _ = repo.touch_last_used(&token_id).await;
    });

    if token.user_id.is_none() && token.access_levels.is_none() {
        request.extensions_mut().insert(MachineAdmin);
    }
    let user_ctx = match token.user_id.as_deref() {
        // PAT linked to a real user — load user document for effective levels
        Some(user_id) => {
            let user = auth
                .user_repo
                .find_user_by_id(user_id)
                .await
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
                .ok_or(StatusCode::UNAUTHORIZED)?;

            let auth_user = AuthenticatedUser {
                user_id: user.id.clone(),
                email: user.email.clone(),
                name: user.name.clone(),
                is_admin: user.is_admin,
            };
            UserContext::from_user_doc(auth_user, &user)
        }
        // User-less PAT — bounded by the token's access_levels when set,
        // otherwise full admin (historical behaviour).
        None => match token.access_levels.clone() {
            Some(levels) => UserContext {
                user: AuthenticatedUser {
                    user_id: token.id.clone(),
                    email: format!("pat:{}@lekton", token.name),
                    name: Some(token.name.clone()),
                    is_admin: false,
                },
                effective_access_levels: levels,
                budget_plan: None,
                can_write: token.can_write,
                can_read_draft: false,
                can_write_draft: false,
            },
            None => UserContext {
                user: AuthenticatedUser {
                    user_id: token.id.clone(),
                    email: format!("pat:{}@lekton", token.name),
                    name: Some(token.name.clone()),
                    is_admin: true,
                },
                effective_access_levels: vec![],
                budget_plan: None,
                can_write: true,
                can_read_draft: true,
                can_write_draft: true,
            },
        },
    };

    request.extensions_mut().insert(user_ctx);
    Ok(next.run(request).await)
}

/// An authenticated, unbounded historical machine PAT has no user record.
/// Only handlers that already supported these credentials should use this.
#[derive(Clone, Copy)]
pub(super) struct MachineAdmin;

fn extract_bearer(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
}
