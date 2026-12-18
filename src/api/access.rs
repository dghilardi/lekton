//! Shared policy and audit boundary for REST and Leptos access changes.
use super::admin::UpdateAccessLevelRequest;
use crate::app::AppState;
use crate::auth::authorization::{Permission, Scope};
use crate::auth::guard::{require_permission, Authority};
use crate::auth::models::AuthenticatedUser;
use crate::db::audit_repository::{AccessEvent, CatalogChange, CatalogOperation, Channel, Outcome};
use crate::db::auth_models::AccessLevelEntity;
use crate::error::AppError;
use chrono::Utc;

pub(crate) enum LevelEdit {
    Create(UpdateAccessLevelRequest),
    Update(UpdateAccessLevelRequest),
    Delete,
}

impl AccessEvent {
    async fn record(
        &self,
        state: &AppState,
        outcome: Outcome,
        change: Option<CatalogChange>,
    ) -> Result<(), AppError> {
        state
            .audit_repo
            .append_access(Self {
                timestamp: Utc::now(),
                outcome,
                change,
                ..self.clone()
            })
            .await
    }

    async fn finish<T>(
        &self,
        state: &AppState,
        result: Result<T, AppError>,
    ) -> Result<T, AppError> {
        let outcome = match &result {
            Ok(_) => Outcome::Applied,
            Err(AppError::Forbidden(_)) => Outcome::Denied,
            Err(AppError::BadRequest(_) | AppError::NotFound(_)) => Outcome::Rejected,
            Err(_) => Outcome::Unknown,
        };
        if let Err(error) = self.record(state, outcome, None).await {
            // A successful write must not be replayed if only the outcome failed.
            tracing::error!(request_id = %self.request_id, ?outcome, %error, "Could not append access change outcome");
        }
        result
    }
}

pub(crate) async fn change_level(
    state: &AppState,
    actor: &AuthenticatedUser,
    channel: Channel,
    name: String,
    edit: LevelEdit,
) -> Result<AccessLevelEntity, AppError> {
    let event = AccessEvent {
        timestamp: Utc::now(),
        request_id: uuid::Uuid::new_v4().to_string(),
        actor_id: actor.user_id.clone(),
        channel,
        action: Permission::AccessLevelsManage,
        target_level: name.clone(),
        operation: match edit {
            LevelEdit::Create(_) => CatalogOperation::Create,
            LevelEdit::Update(_) => CatalogOperation::Update,
            LevelEdit::Delete => CatalogOperation::Delete,
        },
        outcome: Outcome::Requested,
        change: None,
    };
    let result = async {
        if require_permission(state, actor, event.action, &Scope::Global).await?
            != Authority::Administrator
        {
            return Err(AppError::Forbidden("Admin privileges required".into()));
        }
        let repo = &state.access_level_repo;
        let existing =
            if matches!(edit, LevelEdit::Create(_)) {
                if name.is_empty() {
                    return Err(AppError::BadRequest(
                        "Access level name cannot be empty".into(),
                    ));
                }
                None
            } else {
                Some(repo.find_by_name(&name).await?.ok_or_else(|| {
                    AppError::NotFound(format!("Access level '{name}' not found"))
                })?)
            };
        let before = existing.as_ref().map(|l| l.inherits_from.clone());
        let req = match edit {
            LevelEdit::Create(req) | LevelEdit::Update(req) => req,
            LevelEdit::Delete => {
                let level = existing.ok_or_else(|| AppError::NotFound(name.clone()))?;
                if level.is_system {
                    return Err(AppError::Forbidden(format!(
                        "Cannot delete system access level '{name}'"
                    )));
                }
                event
                    .record(
                        state,
                        Outcome::Requested,
                        Some(CatalogChange {
                            before,
                            after: None,
                            label_changed: false,
                            description_changed: false,
                        }),
                    )
                    .await?;
                repo.delete(&name).await?;
                return Ok(level);
            }
        };
        let level = AccessLevelEntity {
            name,
            label: req.label,
            description: req.description,
            inherits_from: req.inherits_from,
            is_system: existing.as_ref().is_some_and(|l| l.is_system),
            created_at: existing.as_ref().map_or_else(Utc::now, |l| l.created_at),
        };
        event
            .record(
                state,
                Outcome::Requested,
                Some(CatalogChange {
                    before,
                    after: Some(level.inherits_from.clone()),
                    label_changed: existing.as_ref().is_some_and(|l| l.label != level.label),
                    description_changed: existing
                        .as_ref()
                        .is_some_and(|l| l.description != level.description),
                }),
            )
            .await?;
        if let Some(old) = existing {
            repo.update(level.clone()).await?;
            if old.inherits_from != level.inherits_from {
                crate::jobs::recompute_access_levels::spawn_recompute_for_level(
                    old.name,
                    repo.clone(),
                    state.user_repo.clone(),
                );
            }
        } else {
            repo.create(level.clone()).await?;
        }
        Ok(level)
    }
    .await;
    event.finish(state, result).await
}
