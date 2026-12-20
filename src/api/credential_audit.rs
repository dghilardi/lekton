//! Every PAT and service token write goes through [`CredentialWriter`], from
//! REST and from the web UI. It records a durable intent before the write and
//! its outcome after, plus refusals. Only IDs, the kind and the owner are
//! recorded: never the raw token, its hash, its name or its scopes.
use crate::app::AppState;
use crate::auth::guard::is_live_administrator;
use crate::auth::models::AuthenticatedUser;
use crate::db::audit_repository::{
    AuditRepository, Channel, CredentialAction, CredentialEvent, CredentialKind,
    CredentialOperation, Outcome,
};
use crate::db::service_token_models::ServiceToken;
use crate::db::service_token_repository::ServiceTokenRepository;
use crate::db::user_repository::UserRepository;
use crate::error::AppError;
use chrono::Utc;

fn kind(token: &ServiceToken) -> CredentialKind {
    match (token.is_pat(), &token.user_id) {
        (true, Some(_)) => CredentialKind::Pat,
        (true, None) => CredentialKind::Machine,
        (false, _) => CredentialKind::Service,
    }
}

fn outcome(result: &Result<(), AppError>) -> Outcome {
    match result {
        Ok(()) => Outcome::Applied,
        Err(AppError::Forbidden(_) | AppError::NotFound(_)) => Outcome::Denied,
        Err(AppError::BadRequest(_)) => Outcome::Rejected,
        Err(_) => Outcome::Unknown,
    }
}

/// Only carry an unverified caller-supplied ID on early refusals if it is a
/// canonical UUID, so a raw opaque token passed by mistake or an oversized
/// payload can never reach `audit_events`.
fn safe_unverified_id(id: &str) -> Option<String> {
    uuid::Uuid::parse_str(id).ok().map(|_| id.to_owned())
}

/// Who may change an existing token.
#[derive(Clone, Copy)]
pub(crate) enum Holder {
    /// The PAT's owner.
    Owner,
    /// A Super Admin acting on any PAT.
    AdminPat,
    /// A Super Admin acting on any token.
    Admin,
}

pub(crate) struct CredentialWriter<'a> {
    audit: &'a dyn AuditRepository,
    tokens: &'a dyn ServiceTokenRepository,
    users: &'a dyn UserRepository,
    demo_mode: bool,
    actor: &'a AuthenticatedUser,
    channel: Channel,
}

impl<'a> CredentialWriter<'a> {
    pub fn new(state: &'a AppState, actor: &'a AuthenticatedUser, channel: Channel) -> Self {
        Self {
            audit: state.audit_repo.as_ref(),
            tokens: state.service_token_repo.as_ref(),
            users: state.user_repo.as_ref(),
            demo_mode: state.demo_mode,
            actor,
            channel,
        }
    }

    async fn admin_only(&self) -> Result<(), AppError> {
        if is_live_administrator(self.users, self.demo_mode, self.actor).await? {
            Ok(())
        } else {
            Err(AppError::Forbidden("Admin privileges required".into()))
        }
    }

    /// Store a new token. Machine PATs and service tokens need a live Super Admin.
    pub async fn create(&self, token: ServiceToken) -> Result<(), AppError> {
        let mut event = self.event(CredentialOperation::Create);
        let result = async {
            if kind(&token) != CredentialKind::Pat {
                self.admin_only().await?;
            } else if token.user_id.as_deref() != Some(self.actor.user_id.as_str()) {
                return Err(AppError::Forbidden(
                    "PATs are created for the caller".into(),
                ));
            }
            describe(&mut event, &token);
            self.request(&event).await?;
            self.tokens.create(token).await
        }
        .await;
        self.finish(event, &result).await;
        result
    }

    /// Refuse and record a non-admin caller before any request validation.
    pub async fn require_admin(&self, operation: CredentialOperation) -> Result<(), AppError> {
        let result = self.admin_only().await;
        if result.is_err() {
            self.finish(self.event(operation), &result).await;
        }
        result
    }

    pub async fn set_active(&self, id: &str, active: bool, holder: Holder) -> Result<(), AppError> {
        let operation = if active {
            CredentialOperation::Activate
        } else {
            CredentialOperation::Deactivate
        };
        self.change(id, operation, holder, || self.tokens.set_active(id, active))
            .await
    }

    /// Permanently delete the caller's own PAT.
    pub async fn delete_own(&self, id: &str) -> Result<(), AppError> {
        let user = self.actor.user_id.as_str();
        self.change(id, CredentialOperation::Delete, Holder::Owner, || {
            self.tokens.delete_pat(id, user)
        })
        .await
    }

    async fn change<F, Fut>(
        &self,
        id: &str,
        operation: CredentialOperation,
        holder: Holder,
        write: F,
    ) -> Result<(), AppError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<(), AppError>>,
    {
        let mut event = self.event(operation);
        event.credential_id = safe_unverified_id(id);
        let result = async {
            if !matches!(holder, Holder::Owner) {
                self.admin_only().await?;
            }
            let token = self
                .tokens
                .find_by_id(id)
                .await?
                .ok_or_else(|| AppError::NotFound(format!("Token '{id}' not found")))?;
            describe(&mut event, &token);
            match holder {
                Holder::Owner if token.user_id.as_deref() != Some(self.actor.user_id.as_str()) => {
                    return Err(AppError::Forbidden("You do not own this token".into()));
                }
                Holder::AdminPat if !token.is_pat() => {
                    return Err(AppError::BadRequest(
                        "This endpoint only manages PATs".into(),
                    ));
                }
                _ => {}
            }
            self.request(&event).await?;
            write().await
        }
        .await;
        self.finish(event, &result).await;
        result
    }

    fn event(&self, operation: CredentialOperation) -> CredentialEvent {
        CredentialEvent {
            timestamp: Utc::now(),
            request_id: uuid::Uuid::new_v4().to_string(),
            actor_id: self.actor.user_id.clone(),
            channel: self.channel,
            action: CredentialAction::Manage,
            operation,
            credential_id: None,
            credential_kind: None,
            target_user_id: None,
            outcome: Outcome::Requested,
        }
    }

    async fn request(&self, event: &CredentialEvent) -> Result<(), AppError> {
        let mut event = event.clone();
        event.timestamp = Utc::now();
        self.audit.append_credential(event).await
    }

    async fn finish(&self, event: CredentialEvent, result: &Result<(), AppError>) {
        let event = CredentialEvent {
            timestamp: Utc::now(),
            outcome: outcome(result),
            ..event
        };
        // Failure here must not cause callers to replay a committed operation.
        if let Err(error) = self.audit.append_credential(event.clone()).await {
            tracing::error!(request_id=%event.request_id, outcome=?event.outcome, %error, "Cannot record credential outcome");
        }
    }
}

fn describe(event: &mut CredentialEvent, token: &ServiceToken) {
    event.credential_id = Some(token.id.clone());
    event.credential_kind = Some(kind(token));
    event.target_user_id = token.user_id.clone();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::audit_repository::{
        AccessEvent, AuditEvent, AuditFilter, AuditPage, AuditRecord,
    };
    use async_trait::async_trait;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Audit {
        events: Mutex<Vec<CredentialEvent>>,
        fail: bool,
    }

    #[async_trait]
    impl AuditRepository for Audit {
        async fn append(&self, _: AuditEvent) -> Result<(), AppError> {
            unreachable!()
        }
        async fn append_access(&self, _: AccessEvent) -> Result<(), AppError> {
            unreachable!()
        }
        async fn append_credential(&self, event: CredentialEvent) -> Result<(), AppError> {
            if self.fail {
                return Err(AppError::Database("down".into()));
            }
            self.events.lock().unwrap().push(event);
            Ok(())
        }
        async fn history(
            &self,
            _: AuditFilter,
            _: Option<String>,
        ) -> Result<AuditPage<AuditRecord>, AppError> {
            unreachable!()
        }
        async fn role_history(
            &self,
            _: Option<String>,
            _: Option<String>,
            _: Option<String>,
            _: Option<String>,
        ) -> Result<AuditPage, AppError> {
            unreachable!()
        }
    }

    #[derive(Default)]
    struct Tokens(Mutex<Vec<ServiceToken>>);

    #[async_trait]
    impl ServiceTokenRepository for Tokens {
        async fn create(&self, token: ServiceToken) -> Result<(), AppError> {
            self.0.lock().unwrap().push(token);
            Ok(())
        }
        async fn find_by_hash(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn find_by_name(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn find_by_id(&self, id: &str) -> Result<Option<ServiceToken>, AppError> {
            Ok(self.0.lock().unwrap().iter().find(|t| t.id == id).cloned())
        }
        async fn list_all(&self) -> Result<Vec<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn deactivate(&self, _: &str) -> Result<(), AppError> {
            unreachable!()
        }
        async fn touch_last_used(&self, _: &str) -> Result<(), AppError> {
            unreachable!()
        }
        async fn check_scope_overlap(
            &self,
            _: &[String],
            _: Option<&str>,
        ) -> Result<bool, AppError> {
            unreachable!()
        }
        async fn set_active(&self, id: &str, active: bool) -> Result<(), AppError> {
            for token in self.0.lock().unwrap().iter_mut().filter(|t| t.id == id) {
                token.is_active = active;
            }
            Ok(())
        }
        async fn list_by_user_id(&self, _: &str) -> Result<Vec<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn list_pats_paginated(
            &self,
            _: u64,
            _: u64,
        ) -> Result<(Vec<ServiceToken>, u64), AppError> {
            unreachable!()
        }
        async fn delete_pat(&self, id: &str, _: &str) -> Result<(), AppError> {
            self.0.lock().unwrap().retain(|t| t.id != id);
            Ok(())
        }
    }

    fn user(id: &str, is_admin: bool) -> AuthenticatedUser {
        AuthenticatedUser {
            user_id: id.into(),
            email: format!("{id}@test"),
            name: None,
            is_admin,
        }
    }

    fn token(id: &str, owner: Option<&str>, token_type: &str) -> ServiceToken {
        ServiceToken {
            id: id.into(),
            name: "secret-looking name".into(),
            token_hash: "hash-must-not-leak".into(),
            allowed_scopes: vec!["scope/*".into()],
            token_type: token_type.into(),
            user_id: owner.map(Into::into),
            can_write: false,
            access_levels: None,
            grants: None,
            created_by: "x".into(),
            created_at: Utc::now(),
            last_used_at: None,
            is_active: true,
        }
    }

    fn users_with_admin(id: &str, is_admin: bool) -> crate::test_utils::MockUserRepository {
        let repo = crate::test_utils::MockUserRepository::default();
        repo.users
            .lock()
            .unwrap()
            .push(crate::db::auth_models::User {
                id: id.into(),
                email: format!("{id}@test"),
                name: None,
                provider_sub: id.into(),
                provider_type: "oidc".into(),
                assigned_access_levels: vec![],
                effective_access_levels: vec![],
                is_admin,
                budget_plan: None,
                can_write: false,
                can_read_draft: false,
                can_write_draft: false,
                created_at: Utc::now(),
                last_login_at: None,
            });
        repo
    }

    fn writer<'a>(
        audit: &'a Audit,
        tokens: &'a Tokens,
        users: &'a crate::test_utils::MockUserRepository,
        actor: &'a AuthenticatedUser,
    ) -> CredentialWriter<'a> {
        CredentialWriter {
            audit,
            tokens,
            users,
            demo_mode: false,
            actor,
            channel: Channel::Web,
        }
    }

    fn outcomes(audit: &Audit) -> Vec<Outcome> {
        audit
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|e| e.outcome)
            .collect()
    }

    #[tokio::test]
    async fn owner_changes_record_intent_and_outcome_without_secrets() {
        let (audit, tokens, users, alice) = (
            Audit::default(),
            Tokens::default(),
            users_with_admin("alice", false),
            user("alice", false),
        );
        let w = writer(&audit, &tokens, &users, &alice);
        w.create(token("t1", Some("alice"), "pat")).await.unwrap();
        w.set_active("t1", false, Holder::Owner).await.unwrap();
        w.delete_own("t1").await.unwrap();
        assert!(tokens.0.lock().unwrap().is_empty());
        let events = audit.events.lock().unwrap();
        let ops: Vec<_> = events.iter().map(|e| (e.operation, e.outcome)).collect();
        use CredentialOperation::*;
        assert_eq!(
            ops,
            [Create, Create, Deactivate, Deactivate, Delete, Delete]
                .into_iter()
                .zip([Outcome::Requested, Outcome::Applied].into_iter().cycle())
                .collect::<Vec<_>>()
        );
        for pair in events.chunks(2) {
            assert_eq!(pair[0].request_id, pair[1].request_id);
        }
        for event in events.iter() {
            assert_eq!(event.credential_id.as_deref(), Some("t1"));
            assert_eq!(event.credential_kind, Some(CredentialKind::Pat));
            assert_eq!(event.target_user_id.as_deref(), Some("alice"));
            let json = serde_json::to_string(event).unwrap();
            for secret in ["hash-must-not-leak", "secret-looking name", "scope/*"] {
                assert!(!json.contains(secret), "{json}");
            }
        }
    }

    #[tokio::test]
    async fn refusals_are_recorded_and_change_nothing() {
        let (audit, tokens) = (Audit::default(), Tokens::default());
        tokens
            .0
            .lock()
            .unwrap()
            .push(token("t1", Some("alice"), "pat"));
        tokens.0.lock().unwrap().push(token("svc", None, "service"));
        let users = users_with_admin("root", true);
        let bob = user("bob", false);
        let w = writer(&audit, &tokens, &users, &bob);
        assert!(matches!(
            w.set_active("t1", false, Holder::Owner).await,
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            w.delete_own("t1").await,
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            w.set_active("t1", false, Holder::AdminPat).await,
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            w.create(token("m", None, "pat")).await,
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            w.create(token("p", Some("alice"), "pat")).await,
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            w.require_admin(CredentialOperation::Create).await,
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            w.set_active("missing", true, Holder::Owner).await,
            Err(AppError::NotFound(_))
        ));
        assert_eq!(outcomes(&audit), vec![Outcome::Denied; 7]);
        assert_eq!(tokens.0.lock().unwrap().len(), 2);
        assert!(tokens.0.lock().unwrap().iter().all(|t| t.is_active));

        let admin = user("root", true);
        let w = writer(&audit, &tokens, &users, &admin);
        assert!(matches!(
            w.set_active("svc", false, Holder::AdminPat).await,
            Err(AppError::BadRequest(_))
        ));
        assert_eq!(outcomes(&audit).last(), Some(&Outcome::Rejected));
        w.require_admin(CredentialOperation::Create).await.unwrap();
        w.set_active("svc", false, Holder::Admin).await.unwrap();
        let events = audit.events.lock().unwrap();
        let last = events.last().unwrap();
        assert_eq!(
            (last.outcome, last.credential_kind),
            (Outcome::Applied, Some(CredentialKind::Service))
        );
        assert_eq!(last.target_user_id, None);
    }

    #[tokio::test]
    async fn a_failed_intent_blocks_the_write() {
        let (audit, tokens, users, admin) = (
            Audit {
                fail: true,
                ..Default::default()
            },
            Tokens::default(),
            users_with_admin("root", true),
            user("root", true),
        );
        tokens.0.lock().unwrap().push(token("m", None, "pat"));
        let w = writer(&audit, &tokens, &users, &admin);
        assert!(w.create(token("new", None, "pat")).await.is_err());
        assert!(w.set_active("m", false, Holder::AdminPat).await.is_err());
        let stored = tokens.0.lock().unwrap();
        assert_eq!(stored.len(), 1);
        assert!(stored[0].is_active);
    }

    #[tokio::test]
    async fn demoted_admin_with_stale_jwt_is_denied_and_audited() {
        let (audit, tokens) = (Audit::default(), Tokens::default());
        tokens.0.lock().unwrap().push(token("svc", None, "service"));
        // DB says root is no longer an admin, even though the JWT still claims is_admin = true.
        let users = users_with_admin("root", false);
        let stale_admin = user("root", true);
        let w = writer(&audit, &tokens, &users, &stale_admin);

        assert!(matches!(
            w.require_admin(CredentialOperation::Create).await,
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            w.create(token("m", None, "pat")).await,
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            w.set_active("svc", false, Holder::Admin).await,
            Err(AppError::Forbidden(_))
        ));
        assert_eq!(outcomes(&audit), vec![Outcome::Denied; 3]);
        assert_eq!(tokens.0.lock().unwrap().len(), 1);
        assert!(tokens.0.lock().unwrap()[0].is_active);
    }

    #[tokio::test]
    async fn raw_token_passed_as_id_never_reaches_audit_storage() {
        let (audit, tokens) = (Audit::default(), Tokens::default());
        let users = users_with_admin("alice", false);
        let alice = user("alice", false);
        let w = writer(&audit, &tokens, &users, &alice);

        let raw_secret = crate::auth::token_service::TokenService::generate_opaque_token();
        let valid_uuid = uuid::Uuid::new_v4().to_string();
        assert!(matches!(
            w.set_active(&raw_secret, false, Holder::Owner).await,
            Err(AppError::NotFound(_))
        ));
        assert!(matches!(
            w.set_active(&raw_secret, false, Holder::AdminPat).await,
            Err(AppError::Forbidden(_))
        ));
        assert!(matches!(
            w.set_active(&valid_uuid, false, Holder::AdminPat).await,
            Err(AppError::Forbidden(_))
        ));

        let events = audit.events.lock().unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].credential_id, None);
        assert_eq!(events[1].credential_id, None);
        assert_eq!(
            events[2].credential_id.as_deref(),
            Some(valid_uuid.as_str())
        );
        let dump = serde_json::to_string(&*events).unwrap();
        assert!(!dump.contains(&raw_secret), "raw secret leaked: {dump}");
    }
}
