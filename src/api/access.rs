//! Shared policy and audit boundary for REST and Leptos access changes.
use super::admin::UpdateAccessLevelRequest;
use crate::app::AppState;
use crate::auth::authorization::{Grant, Permission, Role, Scope};
use crate::auth::models::AuthenticatedUser;
use crate::db::audit_repository::{
    AccessChange, AccessEvent, AccessTarget, AuditEvent, CatalogChange, CatalogOperation, Channel,
    Outcome, UserAccessChange,
};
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
        change: Option<AccessChange>,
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
            Err(AppError::Conflict(_)) => Outcome::Conflict,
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
        target: AccessTarget::Catalog {
            target_level: name.clone(),
            operation: match edit {
                LevelEdit::Create(_) => CatalogOperation::Create,
                LevelEdit::Update(_) => CatalogOperation::Update,
                LevelEdit::Delete => CatalogOperation::Delete,
            },
        },
        outcome: Outcome::Requested,
        change: None,
    };
    let mut creator = None;
    let result = async {
        let policy = AccessPolicy::load(state, actor, Permission::AccessLevelsDelegate).await?;
        if matches!(edit, LevelEdit::Create(_)) {
            if name.is_empty()
                || name.len() > 64
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            {
                return Err(AppError::BadRequest(
                    "Use 1–64 letters, digits, hyphens or underscores".into(),
                ));
            }
            if policy.levels.iter().any(|l| l.name == name) {
                return Err(AppError::BadRequest(format!(
                    "Access level '{name}' already exists"
                )));
            }
        }
        if !policy.admin {
            match &edit {
                // Only an unused level can be deleted, see below.
                LevelEdit::Delete if !policy.controls(&name) => return Err(denied()),
                LevelEdit::Delete | LevelEdit::Update(_) => {}
                LevelEdit::Create(req) => {
                    if !req.inherits_from.is_empty() {
                        return Err(denied());
                    }
                    // Records left by a deletion before levels had to be unused
                    // can still name it. A delegate must never reclaim them.
                    let mut used = state.access_level_repo.references(&name).await?;
                    let scope = Scope::AccessLevel(name.clone());
                    if !state.role_repo.holders(&scope).await?.is_empty() {
                        used.push("role grants");
                    }
                    if !used.is_empty() {
                        return Err(AppError::Conflict(format!(
                            "'{name}' is still referenced by {}. Ask a Super Admin to create it.",
                            used.join(", ")
                        )));
                    }
                    creator = Some(policy.creator_roles(&name)?);
                }
            }
        }
        let repo = &state.access_level_repo;
        let existing = if matches!(edit, LevelEdit::Create(_)) {
            if name.is_empty() {
                return Err(AppError::BadRequest(
                    "Access level name cannot be empty".into(),
                ));
            }
            None
        } else {
            Some(
                policy
                    .levels
                    .iter()
                    .find(|level| level.name == name)
                    .cloned()
                    .ok_or_else(|| {
                        AppError::NotFound(format!("Access level '{name}' not found"))
                    })?,
            )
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
                // shortcut: a write landing between this check and the delete can
                // still leave a dangling reference; only Super Admins can reclaim it.
                let used = repo.references(&name).await?;
                if !used.is_empty() {
                    return Err(AppError::Conflict(format!(
                        "Access level '{name}' is still used by {}. Remove it from them before deleting it.",
                        used.join(", ")
                    )));
                }
                event
                    .record(
                        state,
                        Outcome::Requested,
                        Some(AccessChange::Catalog(CatalogChange {
                            before,
                            after: None,
                            label_changed: false,
                            description_changed: false,
                        })),
                    )
                    .await?;
                revoke_grants(state, actor, channel, &event.request_id, &name).await?;
                repo.delete(&name).await?;
                return Ok(level);
            }
        };
        // The parents are stored in the requested event: refuse unknown ones before it.
        if let Some(parent) = req
            .inherits_from
            .iter()
            .find(|parent| !policy.levels.iter().any(|level| &level.name == *parent))
        {
            return Err(AppError::BadRequest(format!(
                "Inherited access level '{parent}' does not exist"
            )));
        }
        if let Some(old) = &existing {
            if !policy.admin {
                if !policy.can_receive(old)
                    || old.label != req.label
                    || old.description != req.description
                {
                    return Err(denied());
                }
                // Authorize each changed parent, never the receiving level.
                policy.check_delta(&old.inherits_from, &req.inherits_from)?;
                // Prevent cross-delegate lockout: adding a parent to a level (or
                // an ancestor of a level) managed by another active Access
                // Administrator who does not control that parent would lock them
                // out of assigning or unassigning their own level.
                ensure_no_delegate_lockout(
                    state,
                    actor,
                    &policy.levels,
                    &old.name,
                    &old.inherits_from,
                    &req.inherits_from,
                )
                .await?;
            }
        }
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
                Some(AccessChange::Catalog(CatalogChange {
                    before,
                    after: Some(level.inherits_from.clone()),
                    label_changed: existing.as_ref().is_some_and(|l| l.label != level.label),
                    description_changed: existing
                        .as_ref()
                        .is_some_and(|l| l.description != level.description),
                })),
            )
            .await?;
        if let Some(old) = existing {
            repo.update(&old, level.clone()).await?;
            let old_parents: HashSet<&str> = old.inherits_from.iter().map(String::as_str).collect();
            let new_parents: HashSet<&str> =
                level.inherits_from.iter().map(String::as_str).collect();
            if old_parents != new_parents {
                crate::jobs::recompute_access_levels::spawn_recompute_for_level(
                    old.name,
                    repo.clone(),
                    state.user_repo.clone(),
                );
            }
        } else {
            // Clear any dormant grants left behind by pre-hardening deletions
            // or concurrent role writes before creating the level so old grants
            // are never silently reactivated.
            if policy.admin {
                revoke_grants(state, actor, channel, &event.request_id, &level.name).await?;
            }
            repo.create(level.clone()).await?;
        }
        Ok(level)
    }
    .await;
    let level = event.finish(state, result).await?;
    if let Some((before, next)) = creator {
        let audit = AuditEvent {
            timestamp: Utc::now(),
            request_id: event.request_id,
            actor_id: actor.user_id.clone(),
            channel: channel_name(channel).into(),
            action: Permission::UsersAssignRoles,
            target_user_id: actor.user_id.clone(),
            outcome: Outcome::Requested,
            change: None,
        };
        // The level already exists and is empty. Never roll back by deleting
        // a level someone else may have started using, or retry a stale grant.
        if !super::roles::persist_roles(state, audit, before, next).await? {
            return Err(AppError::Conflict(format!(
                "Created empty level '{}'. Roles changed. Ask a Super Admin to review its grant.",
                level.name
            )));
        }
    }
    Ok(level)
}

use super::admin::SetUserAccessLevelsRequest;
use crate::auth::authorization::allows;
use crate::db::auth_models::{User, UserAccess};
use crate::db::role_repository::Assignments;
use std::collections::HashSet;

fn channel_name(channel: Channel) -> &'static str {
    match channel {
        Channel::Web => "web",
        Channel::Rest => "rest",
        Channel::System => "system",
    }
}

/// Drop every grant on a level being deleted (or reclaimed by a Super Admin),
/// so a later level with the same name starts without delegates. Each role
/// change is audited separately. The actor's own grant is revoked last so a
/// mid-loop conflict does not lock them out from retrying.
async fn revoke_grants(
    state: &AppState,
    actor: &AuthenticatedUser,
    channel: Channel,
    request_id: &str,
    name: &str,
) -> Result<(), AppError> {
    let scope = Scope::AccessLevel(name.into());
    let mut holders = state.role_repo.holders(&scope).await?;
    holders.sort_by_key(|user| user == &actor.user_id);
    for user in holders {
        let before = state.role_repo.for_user(&user).await?;
        let mut next = before.clone();
        // Drop both grants on this level and any inactive legacy grants whose
        // scope is no longer supported (otherwise `replace_for_user` rejects them).
        next.grants
            .retain(|grant| grant.scope != scope && grant.role.supports(&grant.scope));
        let audit = AuditEvent {
            timestamp: Utc::now(),
            request_id: request_id.into(),
            actor_id: actor.user_id.clone(),
            channel: channel_name(channel).into(),
            action: Permission::UsersAssignRoles,
            target_user_id: user,
            outcome: Outcome::Requested,
            change: None,
        };
        if !super::roles::persist_roles(state, audit, before, next).await? {
            return Err(AppError::Conflict(format!(
                "Roles changed while deleting '{name}'. Try again."
            )));
        }
    }
    Ok(())
}

/// Reject delegated inheritance additions that would lock out another active
/// `AccessAdministrator` who controls the receiving level (or a level inheriting
/// from it) but does not control every newly added parent and its ancestry.
async fn ensure_no_delegate_lockout(
    state: &AppState,
    actor: &AuthenticatedUser,
    levels: &[AccessLevelEntity],
    target_name: &str,
    before: &[String],
    after: &[String],
) -> Result<(), AppError> {
    let old: HashSet<&str> = before.iter().map(String::as_str).collect();
    let added: Vec<&str> = after
        .iter()
        .map(String::as_str)
        .filter(|name| !old.contains(name))
        .collect();
    if added.is_empty() {
        return Ok(());
    }
    let now = Utc::now();
    let affected = crate::jobs::recompute_access_levels::levels_inheriting(target_name, levels);
    let mut checked_holders = HashSet::new();
    for affected_level in &affected {
        let scope = Scope::AccessLevel(affected_level.clone());
        for holder in state.role_repo.holders(&scope).await? {
            if holder == actor.user_id {
                continue;
            }
            if !checked_holders.insert((holder.clone(), affected_level.clone())) {
                continue;
            }
            let assignments = state.role_repo.for_user(&holder).await?;
            if !allows(
                false,
                &assignments.grants,
                Permission::AccessLevelsDelegate,
                &scope,
                now,
            ) {
                continue;
            }
            let holder_controls: HashSet<String> = levels
                .iter()
                .filter(|l| {
                    !l.is_system
                        && allows(
                            false,
                            &assignments.grants,
                            Permission::AccessLevelsDelegate,
                            &Scope::AccessLevel(l.name.clone()),
                            now,
                        )
                })
                .map(|l| l.name.clone())
                .collect();
            if !added
                .iter()
                .all(|parent| controls_with_ancestry(parent, &holder_controls, levels))
            {
                return Err(AppError::Forbidden(
                    "Cannot add inheritance to a level delegated to another administrator".into(),
                ));
            }
        }
    }
    Ok(())
}

fn controls_with_ancestry(
    name: &str,
    controlled: &HashSet<String>,
    levels: &[AccessLevelEntity],
) -> bool {
    let mut seen = HashSet::new();
    let mut pending = vec![name];
    while let Some(node) = pending.pop() {
        if !seen.insert(node) {
            continue;
        }
        if !controlled.contains(node) {
            return false;
        }
        let Some(level) = levels.iter().find(|l| l.name == node) else {
            return false;
        };
        pending.extend(level.inherits_from.iter().map(String::as_str));
    }
    true
}

fn denied() -> AppError {
    AppError::Forbidden("Cannot manage these access levels".into())
}

/// A snapshot for one operation. Control of a parent never follows from
/// control of a child, even if the child already inherits that parent.
pub(crate) struct AccessPolicy {
    pub admin: bool,
    pub levels: Vec<AccessLevelEntity>,
    controlled: HashSet<String>,
    own_levels: HashSet<String>,
    roles: Assignments,
}

impl AccessPolicy {
    pub async fn load(
        state: &AppState,
        actor: &AuthenticatedUser,
        permission: Permission,
    ) -> Result<Self, AppError> {
        let mut own_levels = HashSet::new();
        let admin = if actor.is_admin && state.demo_mode && actor.user_id == "demo-admin" {
            true
        } else {
            let current = state
                .user_repo
                .find_user_by_id(&actor.user_id)
                .await?
                .ok_or_else(denied)?;
            if !actor.is_admin || !current.is_admin {
                // A background recompute may still be pending. Use the live
                // graph as well as cached levels when protecting the actor.
                own_levels.extend(current.effective_access_levels);
                own_levels.extend(
                    state
                        .access_level_repo
                        .compute_effective_levels(&current.assigned_access_levels)
                        .await?,
                );
            }
            actor.is_admin && current.is_admin
        };
        let roles = if admin {
            Assignments::default()
        } else {
            state.role_repo.for_user(&actor.user_id).await?
        };
        let now = Utc::now();
        let levels = state.access_level_repo.list_all().await?;
        let controlled: HashSet<_> = levels
            .iter()
            .filter(|l| {
                !l.is_system
                    && allows(
                        false,
                        &roles.grants,
                        permission,
                        &Scope::AccessLevel(l.name.clone()),
                        now,
                    )
            })
            .map(|l| l.name.clone())
            .collect();
        if !admin && controlled.is_empty() {
            return Err(denied());
        }
        Ok(Self {
            admin,
            levels,
            controlled,
            own_levels,
            roles,
        })
    }

    fn creator_roles(&self, name: &str) -> Result<(Assignments, Assignments), AppError> {
        let now = Utc::now();
        // Inherit the longest remaining active delegation. None means permanent.
        let source = self.roles.grants.iter().filter(|grant| {
            grant.role == Role::AccessAdministrator
                && grant.expires_at.is_none_or(|end| now < end)
                && matches!(&grant.scope, Scope::AccessLevel(id) if self.controlled.contains(id))
        }).max_by_key(|g| (g.expires_at.is_none(), g.expires_at)).ok_or_else(denied)?;
        let mut next = self.roles.clone();
        // Strip inactive legacy grants whose scope is no longer supported so
        // `replace_for_user` does not reject the creator's new grant.
        next.grants.retain(|g| g.role.supports(&g.scope));
        next.grants.push(Grant {
            role: Role::AccessAdministrator,
            scope: Scope::AccessLevel(name.into()),
            expires_at: source.expires_at,
        });
        Ok((self.roles.clone(), next))
    }

    /// Whether the actor holds a delegation on this exact level.
    pub fn controls(&self, name: &str) -> bool {
        self.admin || self.controlled.contains(name)
    }

    pub fn can_receive(&self, level: &AccessLevelEntity) -> bool {
        self.admin || (!level.is_system && !self.own_levels.contains(&level.name))
    }

    pub fn can_delegate(&self, name: &str) -> bool {
        if self.admin {
            return true;
        }
        controls_with_ancestry(name, &self.controlled, &self.levels)
    }

    fn check_delta(&self, before: &[String], after: &[String]) -> Result<(), AppError> {
        if self.admin {
            return Ok(());
        }
        let old: HashSet<_> = before.iter().collect();
        let new: HashSet<_> = after.iter().collect();
        if new.len() != after.len()
            || !old
                .symmetric_difference(&new)
                .all(|name| self.can_delegate(name))
        {
            return Err(denied());
        }
        Ok(())
    }
}

pub(crate) async fn change_user(
    state: &AppState,
    actor: &AuthenticatedUser,
    channel: Channel,
    id: String,
    req: SetUserAccessLevelsRequest,
) -> Result<(User, bool), AppError> {
    let event = AccessEvent {
        timestamp: Utc::now(),
        request_id: uuid::Uuid::new_v4().to_string(),
        actor_id: actor.user_id.clone(),
        channel,
        action: Permission::UsersManageAccess,
        target: AccessTarget::User {
            target_user_id: id.clone(),
        },
        outcome: Outcome::Requested,
        change: None,
    };
    let result = async {
        let policy = AccessPolicy::load(state, actor, event.action).await?;
        let user = state
            .user_repo
            .find_user_by_id(&id)
            .await?
            .ok_or_else(|| AppError::NotFound("User not found".into()))?;
        let before = UserAccess::from(&user);
        // Preserve the original REST defaults for Super Admin. Delegated
        // callers may omit the flags or echo their current values.
        let after = UserAccess {
            assigned_access_levels: req.assigned_access_levels,
            can_write: req.can_write.unwrap_or(!policy.admin && user.can_write),
            can_read_draft: req
                .can_read_draft
                .unwrap_or(!policy.admin && user.can_read_draft),
            can_write_draft: req
                .can_write_draft
                .unwrap_or(!policy.admin && user.can_write_draft),
        };
        if !policy.admin
            && (actor.user_id == id
                || user.is_admin
                || after.can_write != before.can_write
                || after.can_read_draft != before.can_read_draft
                || after.can_write_draft != before.can_write_draft)
        {
            return Err(denied());
        }
        policy.check_delta(
            &before.assigned_access_levels,
            &after.assigned_access_levels,
        )?;
        for name in &after.assigned_access_levels {
            if !policy.levels.iter().any(|l| l.name == *name) {
                return Err(AppError::BadRequest(format!(
                    "Access level '{name}' does not exist"
                )));
            }
        }
        let effective = state
            .access_level_repo
            .compute_effective_levels(&after.assigned_access_levels)
            .await?;
        event
            .record(
                state,
                Outcome::Requested,
                Some(AccessChange::User(UserAccessChange {
                    before,
                    after: after.clone(),
                })),
            )
            .await?;
        let updated = state
            .user_repo
            .set_user_access_levels(&user, &after, effective)
            .await?;
        Ok((updated, policy.admin))
    }
    .await;
    event.finish(state, result).await
}
