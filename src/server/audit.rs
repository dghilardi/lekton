use crate::db::audit_repository::AuditPage;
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
    use crate::auth::authorization::{Permission, Scope};
    use crate::auth::guard::require_permission;
    use crate::error::AppError;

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
    state
        .audit_repo
        .role_history(actor_id, target_user_id, request_id, before)
        .await
        .map_err(|err| match err {
            AppError::BadRequest(_) => super::bad_request("Invalid audit cursor"),
            _ => {
                tracing::error!(%err, "Audit query failed");
                ServerFnError::new("Unable to read role history")
            }
        })
}
