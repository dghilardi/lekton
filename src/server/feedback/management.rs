//! Web feedback management. Resolve all targets from the stored feedback on
//! each operation, even when the caller has already fetched the picker.
use super::*;
use crate::api::feedback_audit::FeedbackAudit;
use crate::auth::authorization::{Permission, Scope};
use crate::auth::guard::{feedback_scope, FeedbackAccess, PermissionGuard};
use crate::db::audit_repository::{FeedbackAction, Outcome};
use crate::db::documentation_feedback_models::{
    DeliveryCompletion, DocumentationFeedback, DocumentationFeedbackStatus,
};
use crate::db::documentation_feedback_repository::{
    DocumentationFeedbackListParams, DocumentationFeedbackPage,
};
use crate::error::AppError;

fn unavailable() -> AppError {
    AppError::Forbidden("Feedback unavailable or outside your permissions".into())
}

fn web_error(error: AppError) -> ServerFnError {
    match error {
        AppError::Forbidden(_) | AppError::NotFound(_) => {
            ServerFnError::new(unavailable().to_string())
        }
        AppError::BadRequest(message) => crate::server::bad_request(message),
        AppError::Conflict(message) => ServerFnError::new(message),
        _ => {
            tracing::error!(%error, "Feedback operation failed");
            ServerFnError::new("Unable to process documentation feedback")
        }
    }
}

async fn access(
    state: &AppState,
    user: &crate::auth::models::AuthenticatedUser,
    permission: Permission,
) -> Result<FeedbackAccess, AppError> {
    if !state.features.documentation_feedback {
        return Err(unavailable());
    }
    PermissionGuard::from_state(state)
        .feedback_access(user, permission)
        .await
}

pub(super) struct Reader {
    pub admin: bool,
    access: FeedbackAccess,
    levels: Option<Vec<String>>,
    drafts: bool,
}

pub(super) async fn reader(state: &AppState) -> Result<Reader, ServerFnError> {
    let ctx = crate::server::require_user_context(state).await?;
    let admin = ctx.user.is_admin;
    let access = if admin {
        // An old admin session must not bypass document visibility after demotion.
        if !state.features.documentation_feedback
            || !matches!(
                PermissionGuard::from_state(state)
                    .require(&ctx.user, Permission::FeedbackRead, &Scope::Global)
                    .await,
                Ok(crate::auth::guard::Authority::Administrator)
            )
        {
            return Err(web_error(unavailable()));
        }
        FeedbackAccess::Global
    } else {
        access(state, &ctx.user, Permission::FeedbackRead)
            .await
            .map_err(web_error)?
    };
    let (levels, drafts) = ctx.document_visibility();
    Ok(Reader {
        admin,
        access,
        levels,
        drafts,
    })
}

pub(super) async fn list(
    state: &AppState,
    reader: &Reader,
    params: DocumentationFeedbackListParams,
) -> Result<DocumentationFeedbackPage, ServerFnError> {
    let repo = &state.documentation_feedback_repo;
    let mut page = match &reader.access {
        FeedbackAccess::Global => repo.list(params).await,
        FeedbackAccess::Sources(sources) => repo.list_scoped(params, sources).await,
    }
    .map_err(web_error)?;
    if reader.admin {
        return Ok(page);
    }
    // A grant can expose the report without granting access to its document.
    let mut slugs: Vec<_> = page
        .items
        .iter()
        .filter_map(|item| {
            item.target_resource_uri
                .as_deref()?
                .strip_prefix("lekton://docs/")
                .map(str::to_owned)
        })
        .collect();
    slugs.sort_unstable();
    slugs.dedup();
    let visible: std::collections::HashSet<_> = state
        .document_repo
        .find_by_slugs(&slugs)
        .await
        .map_err(web_error)?
        .into_iter()
        .filter(|doc| {
            doc.is_latest
                && !doc.is_archived
                && crate::app::doc_is_accessible(
                    &doc.access_level,
                    doc.is_draft,
                    reader.levels.as_deref(),
                    reader.drafts,
                )
                && reader.access.allows(
                    &doc.source_id
                        .clone()
                        .map(Scope::Source)
                        .unwrap_or(Scope::Global),
                )
        })
        .map(|doc| format!("lekton://docs/{}", doc.slug))
        .collect();
    for item in &mut page.items {
        item.target_resource_uri = item
            .target_resource_uri
            .take()
            .filter(|uri| visible.contains(uri));
        item.related_resources.clear();
        item.supporting_resources.clear();
        item.suggested_target_resource = None;
        if let FeedbackAccess::Sources(sources) = &reader.access {
            item.duplicate_of = None;
            item.related_feedback_ids.clear();
            item.deliveries.retain(|d| sources.contains(&d.source_id));
        }
    }
    Ok(page)
}

pub(super) enum Edit {
    Resolve {
        duplicate: Option<String>,
        note: Option<String>,
    },
    Complete {
        delivery: String,
        note: String,
    },
}

async fn authorized_item(
    state: &AppState,
    access: &FeedbackAccess,
    id: &str,
) -> Result<DocumentationFeedback, AppError> {
    let item = state
        .documentation_feedback_repo
        .find_by_id(id)
        .await?
        .ok_or_else(unavailable)?;
    if !matches!(access, FeedbackAccess::Global)
        && !access.allows(&feedback_scope(state.document_repo.as_ref(), &item).await?)
    {
        return Err(unavailable());
    }
    Ok(item)
}

pub(super) async fn edit(id: String, edit: Edit) -> Result<(), ServerFnError> {
    let state = expect_context::<AppState>();
    let user = require_any_user(&state).await?;
    let action = match edit {
        Edit::Resolve {
            duplicate: None, ..
        } => FeedbackAction::Resolve,
        Edit::Resolve {
            duplicate: Some(_), ..
        } => FeedbackAction::Duplicate,
        Edit::Complete { .. } => FeedbackAction::CompleteDelivery,
    };
    let mut audit = FeedbackAudit::new(state.audit_repo.as_ref(), &user.user_id, "web", action);
    let result = async {
        let grants = access(&state, &user, Permission::FeedbackResolve).await?;
        let mut item = authorized_item(&state, &grants, &id).await?;
        audit.target(&item.id);
        match edit {
            Edit::Complete { delivery, note } => {
                let note = note.trim();
                if note.is_empty() {
                    return Err(AppError::BadRequest(
                        "A note is required to complete a delivery by hand".into(),
                    ));
                }
                let pending = item
                    .deliveries
                    .iter()
                    .find(|d| d.id == delivery)
                    .ok_or_else(unavailable)?;
                audit.delivery(&pending.id);
                if !grants.allows(&Scope::Source(pending.source_id.clone())) {
                    return Err(unavailable());
                }
                item.complete_delivery(
                    &delivery,
                    DeliveryCompletion {
                        completed_by: user.user_id.clone(),
                        source_id: None,
                        reference: None,
                        completed_at: chrono::Utc::now(),
                        note: Some(note.to_owned()),
                    },
                )?;
            }
            Edit::Resolve { note, duplicate } => {
                if let Some(target) = duplicate {
                    let target = target.trim();
                    if target.is_empty() || target == item.id {
                        return Err(AppError::BadRequest(
                            "Choose a different feedback item".into(),
                        ));
                    }
                    item.duplicate_of = Some(authorized_item(&state, &grants, target).await?.id);
                }
                item.status = DocumentationFeedbackStatus::Resolved;
                item.resolution_note = note.filter(|n| !n.trim().is_empty());
            }
        }
        audit.request().await?;
        if !state
            .documentation_feedback_repo
            .save_if_unchanged(item)
            .await?
        {
            return Err(AppError::Conflict(
                "Feedback changed. Reload and retry.".into(),
            ));
        }
        Ok(())
    }
    .await;
    let outcome = match &result {
        Ok(()) => Outcome::Applied,
        Err(AppError::Forbidden(_) | AppError::NotFound(_)) => Outcome::Denied,
        Err(AppError::BadRequest(_)) => Outcome::Rejected,
        Err(AppError::Conflict(_)) => Outcome::Conflict,
        Err(_) => Outcome::Unknown,
    };
    audit.finish(outcome, None).await;
    result.map_err(web_error)
}
