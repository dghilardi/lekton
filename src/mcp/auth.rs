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
//!
//! ## Bounded PATs (`grants` set)
//!
//! A PAT with `grants` never acts as an administrator. Its administrative
//! rights are its grants intersected with the owner's current rights (see
//! [`TokenBound`]); a user-less one holds only its grants. Content access
//! is narrowed by [`narrow`].

use std::sync::Arc;

use axum::{
    extract::State,
    http::{HeaderMap, Request, StatusCode},
    middleware::Next,
    response::Response,
};

use crate::auth::guard::TokenBound;
use crate::auth::models::{AuthenticatedUser, UserContext};
use crate::auth::token_service::TokenService;
use crate::db::service_token_models::ServiceToken;
use crate::db::service_token_repository::ServiceTokenRepository;
use crate::db::user_repository::UserRepository;

/// Shared state needed by the PAT auth middleware.
#[derive(Clone)]
pub struct McpAuthState {
    pub service_token_repo: Arc<dyn ServiceTokenRepository>,
    pub user_repo: Arc<dyn UserRepository>,
    /// When `false`, PATs without limits are rejected.
    pub allow_unlimited_pats: bool,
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

    if !token.is_active || !token.is_pat() || (token.grants.is_none() && !auth.allow_unlimited_pats)
    {
        return Err(StatusCode::UNAUTHORIZED);
    }

    // Update last_used_at (fire-and-forget — don't block the request)
    let repo = auth.service_token_repo.clone();
    let token_id = token.id.clone();
    tokio::spawn(async move {
        let _ = repo.touch_last_used(&token_id).await;
    });

    if token.user_id.is_none() && token.access_levels.is_none() && token.grants.is_none() {
        request.extensions_mut().insert(MachineAdmin);
    }
    if let Some(grants) = token.grants.clone() {
        request.extensions_mut().insert(TokenBound {
            grants,
            owned: token.user_id.is_some(),
        });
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
            let owner = UserContext::from_user_doc(auth_user, &user);
            if token.grants.is_some() {
                narrow(owner, &token)
            } else {
                owner
            }
        }
        // User-less PAT — bounded by the token's access_levels or grants when
        // set, otherwise full admin (historical behaviour).
        None => match token.access_levels.clone() {
            levels if levels.is_some() || token.grants.is_some() => UserContext {
                user: AuthenticatedUser {
                    user_id: token.id.clone(),
                    email: format!("pat:{}@lekton", token.name),
                    name: Some(token.name.clone()),
                    is_admin: false,
                },
                effective_access_levels: levels.unwrap_or_default(),
                budget_plan: None,
                can_write: token.can_write,
                can_read_draft: false,
                can_write_draft: false,
            },
            _ => UserContext {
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

/// A bounded user PAT reads only the levels it lists that its owner can read
/// now (an administrator owner can read any), or the owner's levels when it
/// lists none, and writes only when both the token and the owner may.
fn narrow(mut ctx: UserContext, token: &ServiceToken) -> UserContext {
    let admin = std::mem::take(&mut ctx.user.is_admin);
    if let Some(levels) = &token.access_levels {
        let owned = std::mem::take(&mut ctx.effective_access_levels);
        ctx.effective_access_levels = levels
            .iter()
            .filter(|level| admin || owned.contains(level))
            .cloned()
            .collect();
    }
    ctx.can_write = (admin || ctx.can_write) && token.can_write;
    ctx.can_write_draft = (admin || ctx.can_write_draft) && token.can_write;
    ctx.can_read_draft |= admin;
    ctx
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

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(admin: bool, levels: &[&str], write: bool) -> UserContext {
        UserContext {
            user: AuthenticatedUser {
                user_id: "u".into(),
                email: "u@test".into(),
                name: None,
                is_admin: admin,
            },
            effective_access_levels: levels.iter().map(|l| l.to_string()).collect(),
            budget_plan: None,
            can_write: write,
            can_read_draft: false,
            can_write_draft: write,
        }
    }

    fn token(levels: Option<&[&str]>, write: bool) -> ServiceToken {
        ServiceToken {
            id: "t".into(),
            name: "t".into(),
            token_hash: String::new(),
            allowed_scopes: vec![],
            token_type: "pat".into(),
            user_id: Some("u".into()),
            can_write: write,
            access_levels: levels.map(|l| l.iter().map(|l| l.to_string()).collect()),
            grants: Some(vec![]),
            created_by: "u".into(),
            created_at: chrono::Utc::now(),
            last_used_at: None,
            is_active: true,
        }
    }

    #[test]
    fn bounded_tokens_never_exceed_the_owner_or_act_as_administrators() {
        let ctx = narrow(
            owner(false, &["a", "b"], true),
            &token(Some(&["b", "c"]), true),
        );
        assert_eq!(ctx.effective_access_levels, ["b"]);
        assert!(ctx.can_write && ctx.can_write_draft);

        let ctx = narrow(owner(false, &["a"], false), &token(None, true));
        assert_eq!(ctx.effective_access_levels, ["a"]);
        assert!(!ctx.can_write && !ctx.can_write_draft);

        let ctx = narrow(owner(false, &["a"], true), &token(None, false));
        assert!(!ctx.can_write && !ctx.can_write_draft);

        let ctx = narrow(owner(true, &[], false), &token(Some(&["c"]), false));
        assert!(!ctx.user.is_admin && !ctx.can_read("secret") && ctx.can_read("c"));
        assert!(ctx.can_read_draft && !ctx.can_write);
    }
}
