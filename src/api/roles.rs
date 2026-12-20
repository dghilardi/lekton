//! Super-admin role management. A replacement must match the revision the
//! administrator inspected. Neither the account flag nor access levels are
//! writable through these routes.
use crate::app::AppState;
use crate::auth::{
    authorization::{Permission, Scope},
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

fn validate(next: &Assignments) -> Result<(), AppError> {
    if next.revision < 0 || next.revision == i64::MAX {
        return Err(AppError::BadRequest("Invalid role revision".into()));
    }
    validate_grants(&next.grants)
}

/// Role grants must target a supported scope, not be expired and not repeat.
pub(crate) fn validate_grants(
    grants: &[crate::auth::authorization::Grant],
) -> Result<(), AppError> {
    let now = Utc::now();
    for (i, grant) in grants.iter().enumerate() {
        if !grant.role.supports(&grant.scope)
            || grant.expires_at.is_some_and(|end| end <= now)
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

async fn validate_targets(state: &AppState, id: &str, next: &Assignments) -> Result<(), AppError> {
    ensure_user(state, id).await?;
    validate(next)?;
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
    Ok(())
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
    if let Err(error) = validate_targets(&state, &id, &next).await {
        state
            .audit_repo
            .append(event(Outcome::Rejected, None))
            .await?;
        return Err(error);
    }

    let before = state.role_repo.for_user(&id).await?;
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
    use crate::auth::authorization::{Grant, Role};

    #[test]
    fn rejects_duplicates_expiry_and_invalid_target_kinds() {
        let grant = Grant {
            role: Role::PlatformOperator,
            scope: Scope::Global,
            expires_at: None,
        };
        let valid = |grants| {
            validate(&Assignments {
                revision: 0,
                grants,
            })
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
}
