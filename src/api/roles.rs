//! Super-admin role management. A replacement must match the revision the
//! administrator inspected. Neither the account flag nor access levels are
//! writable through these routes.
use crate::app::AppState;
use crate::auth::{
    authorization::{Grant, Permission, Scope},
    extractor::RequiredAuthUser,
    guard::require_permission,
};
use crate::db::{
    audit_repository::{AuditEvent, Outcome, RoleChange},
    role_repository::Assignments,
};
use crate::error::AppError;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use chrono::Utc;

pub async fn get_roles(
    State(state): State<AppState>,
    RequiredAuthUser(actor): RequiredAuthUser,
    Path(id): Path<String>,
) -> Result<Json<Assignments>, AppError> {
    require_permission(&state, &actor, Permission::UsersAssignRoles, &Scope::Global).await?;
    ensure_user(&state, &id).await?;
    Ok(Json(state.role_repo.for_user(&id).await?))
}

async fn ensure_user(state: &AppState, id: &str) -> Result<(), AppError> {
    state
        .user_repo
        .find_user_by_id(id)
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".into()))?;
    Ok(())
}

fn validate(next: &Assignments, stored: &[Grant]) -> Result<(), AppError> {
    if next.revision < 0 || next.revision == i64::MAX {
        return Err(AppError::BadRequest("Invalid role revision".into()));
    }
    validate_grants(&next.grants, stored)
}

/// Role grants must target a supported scope, not be expired and not repeat.
/// Inactive grants may only repeat the `stored` ones, even after they expire.
pub(crate) fn validate_grants(grants: &[Grant], stored: &[Grant]) -> Result<(), AppError> {
    let now = Utc::now();
    for (i, grant) in grants.iter().enumerate() {
        let expired = grant.expires_at.is_some_and(|end| end <= now);
        if !grant.can_be_saved(stored)
            || (expired && grant.role.supports(&grant.scope))
            || grants[..i]
                .iter()
                .any(|g| g.role == grant.role && g.scope == grant.scope)
        {
            return Err(AppError::BadRequest(
                "Invalid, expired or duplicate role grant".into(),
            ));
        }
    }
    Ok(())
}

/// Returns the current assignments. Their revision may differ from `next`:
/// the caller reports a conflict, and `next` is not validated against them.
async fn validate_targets(
    state: &AppState,
    id: &str,
    next: &Assignments,
) -> Result<Assignments, AppError> {
    ensure_user(state, id).await?;
    let stored = state.role_repo.for_user(id).await?;
    if stored.revision != next.revision {
        return Ok(stored);
    }
    validate(next, &stored.grants)?;
    for grant in &next.grants {
        if let Scope::AccessLevel(name) = &grant.scope {
            if state
                .access_level_repo
                .find_by_name(name)
                .await?
                .is_none_or(|level| level.is_system)
            {
                return Err(AppError::BadRequest(
                    "Choose an existing non-system access level".into(),
                ));
            }
        }
    }
    Ok(stored)
}

pub async fn put_roles(
    State(state): State<AppState>,
    RequiredAuthUser(actor): RequiredAuthUser,
    Path(id): Path<String>,
    Json(next): Json<Assignments>,
) -> Result<StatusCode, AppError> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let event = |outcome, change| AuditEvent {
        timestamp: Utc::now(),
        request_id: request_id.clone(),
        actor_id: actor.user_id.clone(),
        channel: "rest".into(),
        action: Permission::UsersAssignRoles,
        target_user_id: id.clone(),
        outcome,
        change,
    };

    let authorization =
        require_permission(&state, &actor, Permission::UsersAssignRoles, &Scope::Global).await;
    if actor.user_id == id || matches!(authorization, Err(AppError::Forbidden(_))) {
        state
            .audit_repo
            .append(event(Outcome::Denied, None))
            .await?;
        return Err(AppError::Forbidden("Cannot manage these roles".into()));
    }
    authorization?;
    let before = match validate_targets(&state, &id, &next).await {
        Ok(before) => before,
        Err(error) => {
            state
                .audit_repo
                .append(event(Outcome::Rejected, None))
                .await?;
            return Err(error);
        }
    };
    if before.revision != next.revision {
        state
            .audit_repo
            .append(event(Outcome::Conflict, None))
            .await?;
        return Ok(StatusCode::CONFLICT);
    }

    let result = persist_roles(&state, event(Outcome::Requested, None), before, next).await;
    Ok(if result? {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::CONFLICT
    })
}

/// Persist an already authorized replacement. Only catalog creation can
/// construct the additional grant for the caller's own freshly minted scope.
pub(super) async fn persist_roles(
    state: &AppState,
    audit: AuditEvent,
    before: Assignments,
    mut next: Assignments,
) -> Result<bool, AppError> {
    let request_id = &audit.request_id;
    let event = |outcome, change| AuditEvent {
        timestamp: Utc::now(),
        outcome,
        change,
        ..audit.clone()
    };
    // Standalone MongoDB does not support multi-document transactions. Persist
    // intent before writing, then correlate the outcome with the same request.
    let expected = before.revision;
    next.revision = expected
        .checked_add(1)
        .ok_or_else(|| AppError::BadRequest("Invalid role revision".into()))?;
    let change = RoleChange {
        before,
        after: next.clone(),
    };
    state
        .audit_repo
        .append(event(Outcome::Requested, Some(change)))
        .await?;
    let result = state
        .role_repo
        .replace_for_user(&audit.target_user_id, expected, next.grants)
        .await;
    let outcome = match &result {
        Ok(true) => Outcome::Applied,
        Ok(false) => Outcome::Conflict,
        Err(_) => Outcome::Unknown,
    };
    if let Err(error) = state.audit_repo.append(event(outcome, None)).await {
        // Do not invite a replay of a committed write. The durable intent
        // includes both revisions for reconciliation after an outage.
        tracing::error!(%request_id, ?outcome, %error, "Could not append role change outcome");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::authorization::Role;

    #[test]
    fn rejects_duplicates_expiry_and_invalid_target_kinds() {
        let grant = Grant {
            role: Role::PlatformOperator,
            scope: Scope::Global,
            expires_at: None,
        };
        let valid = |grants| {
            validate(
                &Assignments {
                    revision: 0,
                    grants,
                },
                &[],
            )
            .is_ok()
        };
        assert!(valid(vec![grant.clone()]));
        assert!(!valid(vec![grant.clone(), grant.clone()]));
        assert!(!valid(vec![Grant {
            expires_at: Some(Utc::now()),
            ..grant.clone()
        }]));
        assert!(!valid(vec![Grant {
            scope: Scope::Source("alpha".into()),
            ..grant
        }]));
    }

    #[test]
    fn only_a_stored_inactive_grant_may_be_expired() {
        let expired = |scope| Grant {
            role: Role::Auditor,
            scope,
            expires_at: Some(Utc::now()),
        };
        let inactive = [expired(Scope::Source("alpha".into()))];
        assert!(validate_grants(&inactive, &inactive).is_ok());
        assert!(validate_grants(&inactive, &[]).is_err());
        let repeated = [inactive[0].clone(), inactive[0].clone()];
        assert!(validate_grants(&repeated, &inactive).is_err());
        let active = [expired(Scope::Global)];
        assert!(validate_grants(&active, &active).is_err());
    }
}
