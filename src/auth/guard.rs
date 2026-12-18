//! Administrative guards for authenticated web sessions. Read current grants
//! on each operation, so a long-lived session cannot retain a revoked role.
use crate::app::AppState;
use crate::auth::authorization::{allows, Permission, Scope};
use crate::auth::models::AuthenticatedUser;
use crate::db::role_repository::RoleRepository;
use crate::db::user_repository::UserRepository;
use crate::error::AppError;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Authority {
    Administrator,
    Delegated,
}

impl Authority {
    /// Indexing errors may identify restricted documents, schemas and assets.
    pub fn reindex_error(self, detail: Option<String>) -> Option<String> {
        detail.filter(|_| self == Self::Administrator)
    }
}

pub async fn require_permission(
    state: &AppState,
    user: &AuthenticatedUser,
    permission: Permission,
    target: &Scope,
) -> Result<Authority, AppError> {
    PermissionGuard::from_state(state)
        .require(user, permission, target)
        .await
}

/// The repositories [`require_permission`] reads, for callers without an
/// [`AppState`] such as the MCP server.
#[derive(Clone)]
pub struct PermissionGuard {
    pub user_repo: Arc<dyn UserRepository>,
    pub role_repo: Arc<dyn RoleRepository>,
    pub demo_mode: bool,
}

impl PermissionGuard {
    pub fn from_state(state: &AppState) -> Self {
        Self {
            user_repo: state.user_repo.clone(),
            role_repo: state.role_repo.clone(),
            demo_mode: state.demo_mode,
        }
    }

    pub async fn require(
        &self,
        user: &AuthenticatedUser,
        permission: Permission,
        target: &Scope,
    ) -> Result<Authority, AppError> {
        let denied = || AppError::Forbidden("Insufficient permissions".into());
        if self.demo_mode && user.is_admin && user.user_id == "demo-admin" {
            return Ok(Authority::Administrator);
        }
        let current = self
            .user_repo
            .find_user_by_id(&user.user_id)
            .await?
            .ok_or_else(denied)?;
        if current.is_admin && user.is_admin {
            return Ok(Authority::Administrator);
        }
        let assignments = self.role_repo.for_user(&user.user_id).await?;
        if allows(
            false,
            &assignments.grants,
            permission,
            target,
            chrono::Utc::now(),
        ) {
            Ok(Authority::Delegated)
        } else {
            Err(denied())
        }
    }
}
