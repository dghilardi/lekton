//! Administrative guards for authenticated web sessions. Read current grants
//! on each operation, so a long-lived session cannot retain a revoked role.
use crate::app::AppState;
use crate::auth::authorization::{allows, Grant, Permission, Scope};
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

pub async fn is_live_administrator(
    user_repo: &dyn UserRepository,
    demo_mode: bool,
    user: &AuthenticatedUser,
) -> Result<bool, AppError> {
    if !user.is_admin {
        return Ok(false);
    }
    if demo_mode && user.user_id == "demo-admin" {
        return Ok(true);
    }
    Ok(user_repo
        .find_user_by_id(&user.user_id)
        .await?
        .is_some_and(|current| current.is_admin))
}

pub async fn require_live_administrator(
    state: &AppState,
    user: &AuthenticatedUser,
) -> Result<(), AppError> {
    if is_live_administrator(state.user_repo.as_ref(), state.demo_mode, user).await? {
        Ok(())
    } else {
        Err(AppError::Forbidden("Admin privileges required".into()))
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
    /// Set for a bounded PAT: it may never exceed these grants.
    pub token: Option<TokenBound>,
}

/// What a bounded PAT may do: its own grants, and never more than what its
/// owner holds at the time of the check. A user-less PAT has no owner, so
/// its grants alone decide. A bounded PAT never acts as an administrator.
#[derive(Clone, Debug)]
pub struct TokenBound {
    pub grants: Vec<Grant>,
    pub owned: bool,
}

impl PermissionGuard {
    pub fn from_state(state: &AppState) -> Self {
        Self {
            user_repo: state.user_repo.clone(),
            role_repo: state.role_repo.clone(),
            demo_mode: state.demo_mode,
            token: None,
        }
    }

    /// The same guard, limited to a PAT's grants when it has any.
    pub fn bounded_by(&self, token: Option<TokenBound>) -> Self {
        Self {
            token,
            ..self.clone()
        }
    }

    /// A current Super Admin has no grant restrictions. A session alone
    /// cannot keep an administrator's former authority after demotion.
    async fn current_grants(
        &self,
        user: &AuthenticatedUser,
    ) -> Result<Option<Vec<Grant>>, AppError> {
        if self.demo_mode && user.is_admin && user.user_id == "demo-admin" {
            return Ok(None);
        }
        let current = self
            .user_repo
            .find_user_by_id(&user.user_id)
            .await?
            .ok_or_else(denied)?;
        // A PAT carries no session flag; its owner's current account decides.
        if current.is_admin && (user.is_admin || self.token.is_some()) {
            return Ok(None);
        }
        Ok(Some(self.role_repo.for_user(&user.user_id).await?.grants))
    }

    pub async fn require(
        &self,
        user: &AuthenticatedUser,
        permission: Permission,
        target: &Scope,
    ) -> Result<Authority, AppError> {
        let now = chrono::Utc::now();
        if let Some(token) = &self.token {
            if !allows(false, &token.grants, permission, target, now) {
                return Err(denied());
            }
            if !token.owned {
                return Ok(Authority::Delegated);
            }
        }
        let Some(grants) = self.current_grants(user).await? else {
            return Ok(match self.token {
                Some(_) => Authority::Delegated,
                None => Authority::Administrator,
            });
        };
        if allows(false, &grants, permission, target, now) {
            Ok(Authority::Delegated)
        } else {
            Err(denied())
        }
    }

    pub async fn feedback_access(
        &self,
        user: &AuthenticatedUser,
        permission: Permission,
    ) -> Result<FeedbackAccess, AppError> {
        self.source_access(user, permission)
            .await
            .map(|(_, access)| access)
    }

    pub async fn source_access(
        &self,
        user: &AuthenticatedUser,
        permission: Permission,
    ) -> Result<(Authority, SourceAccess), AppError> {
        let now = chrono::Utc::now();
        let Some(token) = &self.token else {
            let Some(grants) = self.current_grants(user).await? else {
                return Ok((Authority::Administrator, SourceAccess::Global));
            };
            let access = SourceAccess::for_grants(&grants, permission, now)?;
            return Ok((Authority::Delegated, access));
        };
        let bound = SourceAccess::for_grants(&token.grants, permission, now)?;
        let owner = match token.owned {
            false => None,
            true => self.current_grants(user).await?,
        };
        let access = match owner {
            None => bound,
            Some(grants) => SourceAccess::for_grants(&grants, permission, now)?.intersect(bound)?,
        };
        Ok((Authority::Delegated, access))
    }
}

fn denied() -> AppError {
    AppError::Forbidden("Insufficient permissions".into())
}

/// Only server-derived values may select the global repository query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SourceAccess {
    Global,
    Sources(Vec<String>),
}

pub type FeedbackAccess = SourceAccess;

impl SourceAccess {
    pub fn ids(&self) -> Option<&[String]> {
        match self {
            Self::Global => None,
            Self::Sources(ids) => Some(ids),
        }
    }

    fn for_grants(
        grants: &[Grant],
        permission: Permission,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<Self, AppError> {
        let mut sources = Vec::new();
        for grant in grants {
            if !allows(
                false,
                std::slice::from_ref(grant),
                permission,
                &grant.scope,
                now,
            ) {
                continue;
            }
            match &grant.scope {
                Scope::Global => return Ok(Self::Global),
                Scope::Source(id) => sources.push(id.clone()),
                Scope::AccessLevel(_) => {}
            }
        }
        sources.sort_unstable();
        sources.dedup();
        if sources.is_empty() {
            Err(denied())
        } else {
            Ok(Self::Sources(sources))
        }
    }

    fn intersect(self, other: Self) -> Result<Self, AppError> {
        match (self, other) {
            (Self::Global, access) | (access, Self::Global) => Ok(access),
            (Self::Sources(mut ids), Self::Sources(other)) => {
                ids.retain(|id| other.contains(id));
                if ids.is_empty() {
                    Err(denied())
                } else {
                    Ok(Self::Sources(ids))
                }
            }
        }
    }

    pub fn allows(&self, scope: &Scope) -> bool {
        match (self, scope) {
            (Self::Global, Scope::Global | Scope::Source(_)) => true,
            (Self::Sources(ids), Scope::Source(id)) => ids.contains(id),
            _ => false,
        }
    }
}

/// Feedback URIs do not identify a release. Every release must agree on
/// the source, otherwise the item stays in the global queue only.
pub async fn feedback_scope(
    documents: &dyn crate::db::repository::DocumentRepository,
    item: &crate::db::documentation_feedback_models::DocumentationFeedback,
) -> Result<Scope, AppError> {
    let Some(slug) = item
        .target_resource_uri
        .as_deref()
        .and_then(|uri| uri.strip_prefix("lekton://docs/"))
        .filter(|slug| !slug.trim().is_empty())
    else {
        return Ok(Scope::Global);
    };
    let versions = documents.find_all_by_slug(slug).await?;
    let Some(source) = versions.first().and_then(|doc| doc.source_id.as_ref()) else {
        return Ok(Scope::Global);
    };
    let scope = Scope::Source(source.clone());
    if scope.is_well_formed()
        && versions
            .iter()
            .all(|d| d.source_id.as_ref() == Some(source))
    {
        Ok(scope)
    } else {
        Ok(Scope::Global)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::authorization::Role;
    use chrono::Utc;

    #[test]
    fn source_management_requires_its_own_role() {
        let grants = [Role::SourceMaintainer, Role::FeedbackManager].map(|role| Grant {
            role,
            scope: Scope::Source(format!("{role:?}")),
            expires_at: None,
        });
        let access =
            SourceAccess::for_grants(&grants, Permission::SourcesRead, Utc::now()).unwrap();
        assert_eq!(access.ids().unwrap(), &["SourceMaintainer"]);
        assert!(SourceAccess::Global.ids().is_none());
    }

    #[test]
    fn feedback_sources_require_a_live_matching_grant_and_preserve_ids() {
        let now = Utc::now();
        let grant = |scope| Grant {
            role: Role::FeedbackManager,
            scope,
            expires_at: None,
        };
        let source = |id: &str| grant(Scope::Source(id.into()));
        let mut grants = vec![
            source("A"),
            source("A"),
            source("b"),
            source("*"),
            source(" c "),
            Grant {
                expires_at: Some(now),
                ..grant(Scope::Global)
            },
            Grant {
                role: Role::Auditor,
                ..grant(Scope::Global)
            },
        ];
        let access = FeedbackAccess::for_grants(&grants, Permission::FeedbackRead, now).unwrap();
        assert_eq!(
            access,
            FeedbackAccess::Sources(vec!["A".into(), "b".into()])
        );
        assert!(!access.allows(&Scope::Global));
        assert!(!access.allows(&Scope::Source("a".into())));
        assert!(FeedbackAccess::for_grants(&[], Permission::FeedbackRead, now).is_err());
        grants.push(grant(Scope::Global));
        assert_eq!(
            FeedbackAccess::for_grants(&grants, Permission::FeedbackResolve, now).unwrap(),
            FeedbackAccess::Global
        );
    }

    #[test]
    fn source_access_intersections_keep_only_common_sources() {
        let ids = |v: &[&str]| SourceAccess::Sources(v.iter().map(|s| s.to_string()).collect());
        let global = SourceAccess::Global;
        assert_eq!(global.clone().intersect(ids(&["a"])).unwrap(), ids(&["a"]));
        assert_eq!(ids(&["a"]).intersect(global.clone()).unwrap(), ids(&["a"]));
        assert_eq!(
            global.clone().intersect(global).unwrap(),
            SourceAccess::Global
        );
        assert_eq!(
            ids(&["a", "b"]).intersect(ids(&["b", "c"])).unwrap(),
            ids(&["b"])
        );
        assert!(ids(&["a"]).intersect(ids(&["b"])).is_err());
    }
}
