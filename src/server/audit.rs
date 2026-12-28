use crate::db::audit_repository::{AuditKind, AuditPage, AuditRecord};
#[cfg(feature = "ssr")]
use crate::error::AppError;
use leptos::prelude::*;
use std::collections::HashMap;

/// A page of the log, with the name of each user it mentions by ID. IDs
/// without an account, such as a deleted user, are left out.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AuditLog {
    #[serde(flatten)]
    pub page: AuditPage<AuditRecord>,
    pub people: HashMap<String, String>,
}

/// A single change may span several sources. Always authorize the whole
/// operation, including filtered pages and requests carrying a cursor.
#[server(ListRoleAudit, "/api")]
pub async fn list_role_audit(
    actor_id: Option<String>,
    target_user_id: Option<String>,
    request_id: Option<String>,
    before: Option<String>,
) -> Result<AuditPage, ServerFnError> {
    audit_state()
        .await?
        .audit_repo
        .role_history(actor_id, target_user_id, request_id, before)
        .await
        .map_err(query_error)
}

#[server(ListAudit, "/api")]
pub async fn list_audit(
    kind: Option<AuditKind>,
    actor_id: Option<String>,
    target_user_id: Option<String>,
    target_level: Option<String>,
    request_id: Option<String>,
    before: Option<String>,
) -> Result<AuditLog, ServerFnError> {
    let state = audit_state().await?;
    // shortcut: reads every account for each page, add a lookup by IDs if a
    // portal has tens of thousands of them.
    let users = state.user_repo.list_users().await.map_err(query_error)?;
    let filter = crate::db::audit_repository::AuditFilter {
        kind,
        actor_id: actor_id.map(|value| user_id(&users, value)),
        target_user_id: target_user_id.map(|value| user_id(&users, value)),
        target_level,
        request_id,
    };
    let page = state
        .audit_repo
        .history(filter, before)
        .await
        .map_err(query_error)?;
    let people = people(users, &page.events);
    Ok(AuditLog { page, people })
}

/// The ID of the user with this email, or the value as it is.
#[cfg(feature = "ssr")]
fn user_id(users: &[crate::db::auth_models::User], value: String) -> String {
    let email = value.trim();
    users
        .iter()
        .find(|user| user.email.eq_ignore_ascii_case(email))
        .map_or_else(|| value.clone(), |user| user.id.clone())
}

#[cfg(feature = "ssr")]
fn people(
    users: Vec<crate::db::auth_models::User>,
    events: &[AuditRecord],
) -> HashMap<String, String> {
    use crate::db::audit_repository::AuditDetails::*;
    let mentioned: std::collections::HashSet<&str> = events
        .iter()
        .flat_map(|event| {
            let target = match &event.details {
                Roles { target_user_id, .. } | UserAccess { target_user_id, .. } => {
                    Some(target_user_id.as_str())
                }
                Credential { target_user_id, .. } => target_user_id.as_deref(),
                _ => None,
            };
            [Some(event.actor_id.as_str()), target]
        })
        .flatten()
        .collect();
    users
        .into_iter()
        .filter(|user| mentioned.contains(user.id.as_str()))
        .map(|user| {
            let label = match user.name.filter(|name| !name.trim().is_empty()) {
                Some(name) => format!("{name} ({})", user.email),
                None => user.email,
            };
            (user.id, label)
        })
        .collect()
}

#[cfg(feature = "ssr")]
async fn audit_state() -> Result<crate::app::AppState, ServerFnError> {
    use crate::auth::authorization::{Permission, Scope};
    use crate::auth::guard::require_permission;

    let state = expect_context::<crate::app::AppState>();
    let actor = super::require_any_user(&state).await?;
    require_permission(&state, &actor, Permission::AuditRead, &Scope::Global)
        .await
        .map_err(|err| match err {
            AppError::Forbidden(_) => ServerFnError::new("Insufficient permissions"),
            _ => {
                tracing::error!(%err, "Audit authorization failed");
                ServerFnError::new("Unable to check audit permissions")
            }
        })?;
    Ok(state)
}

#[cfg(feature = "ssr")]
fn query_error(err: AppError) -> ServerFnError {
    match err {
        AppError::BadRequest(_) => super::bad_request("Invalid audit cursor"),
        _ => {
            tracing::error!(%err, "Audit query failed");
            ServerFnError::new("Unable to read audit history")
        }
    }
}
