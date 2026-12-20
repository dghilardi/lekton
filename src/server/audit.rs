use crate::db::audit_repository::{AuditKind, AuditPage, AuditRecord};
#[cfg(feature = "ssr")]
use crate::error::AppError;
use leptos::prelude::*;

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
) -> Result<AuditPage<AuditRecord>, ServerFnError> {
    let filter = crate::db::audit_repository::AuditFilter {
        kind,
        actor_id,
        target_user_id,
        target_level,
        request_id,
    };
    audit_state()
        .await?
        .audit_repo
        .history(filter, before)
        .await
        .map_err(query_error)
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
