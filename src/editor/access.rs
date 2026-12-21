//! Who may open and save a hand-authored page in the editor.
//!
//! A Super Admin, or a global Content Manager within the levels they can read.
//! Changing a page's access level stays with Super Admins, because it decides
//! who can see the page.
use crate::app::AppState;
use crate::auth::authorization::{Permission, Scope};
use crate::auth::guard::{require_permission, Authority};
use crate::auth::models::{AuthenticatedUser, UserContext};
use crate::db::audit_repository::{Channel, ContentEvent, ContentOperation, Outcome};
use crate::error::AppError;
use chrono::Utc;

pub(crate) use super::component::PAGE_DENIED_MESSAGE as PAGE_DENIED;
pub(crate) const LEVEL_DENIED: &str = "Choose an access level you can read";
pub(crate) const LEVEL_CHANGE_DENIED: &str = "Only a Super Admin can change a page's access level";

/// The page as stored: its level and draft state.
#[derive(Clone, Copy)]
pub(crate) struct StoredPage<'a> {
    pub level: &'a str,
    pub draft: bool,
}

/// Level rules for a Content Manager. `target` is the level being saved;
/// `None` when the page is only opened.
pub(crate) fn check_levels(
    reader: &UserContext,
    stored: Option<StoredPage<'_>>,
    target: Option<&str>,
) -> Result<(), AppError> {
    if let Some(page) = &stored {
        let readable = match page.draft {
            true => reader.can_read_draft(page.level),
            false => reader.can_read(page.level),
        };
        if !readable {
            return Err(AppError::Forbidden(PAGE_DENIED.into()));
        }
    }
    let Some(target) = target else { return Ok(()) };
    match stored {
        Some(page) if page.level != target => Err(AppError::Forbidden(LEVEL_CHANGE_DENIED.into())),
        Some(_) => Ok(()),
        None if reader.can_read(target) => Ok(()),
        None => Err(AppError::Forbidden(LEVEL_DENIED.into())),
    }
}

/// Checks the role against current grants. Returns the levels a Content
/// Manager reads, or `None` for a Super Admin, who has no level limits.
pub(crate) async fn editor_reader(
    state: &AppState,
    user: &AuthenticatedUser,
) -> Result<Option<UserContext>, AppError> {
    content_reader(state, user, Permission::DocumentsEdit).await
}

/// [`editor_reader`] for any global content permission.
pub(crate) async fn content_reader(
    state: &AppState,
    user: &AuthenticatedUser,
    permission: Permission,
) -> Result<Option<UserContext>, AppError> {
    let authority = require_permission(state, user, permission, &Scope::Global).await?;
    if authority == Authority::Administrator {
        return Ok(None);
    }
    // A session may still claim a revoked admin flag; levels come from the record.
    let reader = AuthenticatedUser {
        is_admin: false,
        ..user.clone()
    };
    Ok(Some(crate::app::user_context_for(state, &reader).await?))
}

/// The audit outcome of a content write.
pub(crate) fn outcome<T>(result: &Result<T, AppError>) -> Outcome {
    match result {
        Ok(_) => Outcome::Applied,
        Err(AppError::Forbidden(_)) => Outcome::Denied,
        Err(AppError::BadRequest(_)) => Outcome::Rejected,
        Err(_) => Outcome::Unknown,
    }
}

/// One page save or archive in the Audit Log: an intent before the write,
/// then its outcome. Records the slug and level, never titles or bodies.
pub(crate) struct ContentAudit<'a> {
    state: &'a AppState,
    event: ContentEvent,
}

impl<'a> ContentAudit<'a> {
    pub fn new(state: &'a AppState, actor: &str, action: Permission) -> Self {
        Self {
            state,
            event: ContentEvent {
                timestamp: Utc::now(),
                request_id: uuid::Uuid::new_v4().to_string(),
                actor_id: actor.to_owned(),
                channel: Channel::Web,
                action,
                operation: None,
                slug: None,
                access_level: None,
                outcome: Outcome::Requested,
            },
        }
    }

    /// Set once the caller holds the role, so a caller without it never
    /// stores an arbitrary slug.
    pub fn target(&mut self, operation: Option<ContentOperation>, slug: &str, level: &str) {
        self.event.operation = operation;
        self.event.slug = Some(slug.to_owned());
        self.event.access_level = Some(level.to_owned());
    }

    pub async fn request(&self) -> Result<(), AppError> {
        let event = ContentEvent {
            timestamp: Utc::now(),
            ..self.event.clone()
        };
        self.state.audit_repo.append_content(event).await
    }

    pub async fn finish(&self, outcome: Outcome) {
        let event = ContentEvent {
            timestamp: Utc::now(),
            outcome,
            ..self.event.clone()
        };
        // The page may already be saved: never turn this into a save error.
        if let Err(error) = self.state.audit_repo.append_content(event).await {
            tracing::error!(request_id=%self.event.request_id, ?outcome, %error, "Cannot record content outcome");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader(levels: &[&str], drafts: bool) -> UserContext {
        UserContext {
            user: AuthenticatedUser {
                user_id: "cm".into(),
                email: "cm@test".into(),
                name: None,
                is_admin: false,
            },
            effective_access_levels: levels.iter().map(|l| l.to_string()).collect(),
            budget_plan: None,
            can_write: false,
            can_read_draft: drafts,
            can_write_draft: false,
        }
    }

    fn page(level: &str, draft: bool) -> Option<StoredPage<'_>> {
        Some(StoredPage { level, draft })
    }

    fn denial(result: Result<(), AppError>) -> String {
        match result {
            Err(AppError::Forbidden(message)) => message,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn content_managers_stay_within_levels_they_read_and_keep_page_levels() {
        let cm = reader(&["internal"], false);
        // Open and save pages at a readable level, including built-in ones.
        assert!(check_levels(&cm, page("internal", false), None).is_ok());
        assert!(check_levels(&cm, page("internal", false), Some("internal")).is_ok());
        assert!(check_levels(&cm, None, Some("public")).is_ok());
        assert!(check_levels(&cm, None, Some("internal")).is_ok());
        // Not a page they cannot read, nor a new page they could not read.
        assert_eq!(
            denial(check_levels(&cm, page("secret", false), None)),
            PAGE_DENIED
        );
        assert_eq!(
            denial(check_levels(&cm, page("secret", false), Some("secret"))),
            PAGE_DENIED
        );
        assert_eq!(
            denial(check_levels(&cm, None, Some("secret"))),
            LEVEL_DENIED
        );
        // Moving a page between levels changes who sees it.
        assert_eq!(
            denial(check_levels(&cm, page("internal", false), Some("public"))),
            LEVEL_CHANGE_DENIED
        );
        // A draft needs draft access at its level.
        assert_eq!(
            denial(check_levels(&cm, page("internal", true), None)),
            PAGE_DENIED
        );
        let drafts = reader(&["internal"], true);
        assert!(check_levels(&drafts, page("internal", true), Some("internal")).is_ok());
    }
}
