use crate::db::service_token_models::ServiceToken;
use crate::db::service_token_repository::ServiceTokenRepository;
use crate::error::AppError;

/// The effective grants of a service token after legacy-bypass or DB lookup.
///
/// This is the single source of truth for service-token resolution shared by
/// the ingest, sync, prompt, schema, and asset handlers — each then applies the
/// policy it needs (scope match, `can_write`, …).
pub struct ResolvedServiceToken {
    /// Stable database ID, absent for the environment token.
    pub id: Option<String>,
    /// Scopes this token may act on. The legacy env token resolves to `["*"]`.
    pub scopes: Vec<String>,
    /// Whether the token may create/update content. Read access is implicit.
    pub can_write: bool,
    /// Human-readable token name, for logging. `"legacy"` for the env token.
    pub name: String,
}

/// Resolve a raw service token to its effective grants.
///
/// Accepts the legacy env-var token (full access) or an active scoped token
/// from the database, updating `last_used_at` fire-and-forget. Returns an
/// `AppError` for unknown or deactivated tokens. Callers apply their own scope
/// and `can_write` policy on top of the returned value.
pub async fn resolve_service_token(
    service_token_repo: &dyn ServiceTokenRepository,
    legacy_token: Option<&str>,
    raw_token: &str,
) -> Result<ResolvedServiceToken, AppError> {
    // 1. Legacy token bypass — full access.
    if let Some(legacy) = legacy_token {
        if !legacy.is_empty() && raw_token == legacy {
            return Ok(ResolvedServiceToken {
                id: None,
                scopes: vec!["*".to_string()],
                can_write: true,
                name: "legacy".to_string(),
            });
        }
    }

    // 2. Look up scoped token by hash.
    let token_hash = crate::auth::token_service::TokenService::hash_token(raw_token);
    let token = service_token_repo
        .find_by_hash(&token_hash)
        .await?
        .ok_or_else(|| AppError::Auth("Invalid service token".into()))?;

    if token.is_pat() {
        return Err(AppError::Auth("Invalid service token".into()));
    }

    if !token.is_active {
        return Err(AppError::Auth("Service token is deactivated".into()));
    }

    // Fire-and-forget last_used update
    if let Err(e) = service_token_repo.touch_last_used(&token.id).await {
        tracing::warn!("Failed to update last_used_at for token {}: {e}", token.id);
    }

    Ok(ResolvedServiceToken {
        id: Some(token.id),
        scopes: token.allowed_scopes,
        can_write: token.can_write,
        name: token.name,
    })
}

/// Keep the existing schema and prompt token rules separate from document
/// publishing. The caller needs the authenticated ID even on a scope refusal.
/// None denotes the configured legacy token.
pub(crate) async fn authenticate_artifact_token(
    repo: &dyn ServiceTokenRepository,
    legacy: Option<&str>,
    raw: &str,
) -> Result<Option<ServiceToken>, AppError> {
    if !raw.is_empty() && legacy == Some(raw) {
        return Ok(None);
    }
    let hash = crate::auth::token_service::TokenService::hash_token(raw);
    let token = repo
        .find_by_hash(&hash)
        .await?
        .ok_or_else(|| AppError::Auth("Invalid service token".into()))?;
    if !token.is_active {
        return Err(AppError::Auth("Service token is deactivated".into()));
    }
    Ok(Some(token))
}

pub(crate) async fn authorize_artifact(
    repo: &dyn ServiceTokenRepository,
    token: Option<&ServiceToken>,
    target: &str,
    kind: &str,
) -> Result<(), AppError> {
    let Some(token) = token else { return Ok(()) };
    if !token.can_write {
        return Err(AppError::Forbidden(
            "Token does not have write permission".into(),
        ));
    }
    if !token.matches_slug(target) {
        return Err(AppError::Forbidden(format!(
            "Token does not have access to this {kind} scope"
        )));
    }
    if let Err(err) = repo.touch_last_used(&token.id).await {
        tracing::warn!(
            "Failed to update last_used_at for token {}: {err}",
            token.id
        );
    }
    Ok(())
}

/// Validate a raw service token (legacy or active DB token) without any scope
/// or `can_write` policy. Used where read-level validity is sufficient.
pub async fn validate_service_token(
    service_token_repo: &dyn ServiceTokenRepository,
    legacy_token: Option<&str>,
    raw_token: &str,
) -> Result<(), AppError> {
    resolve_service_token(service_token_repo, legacy_token, raw_token)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::token_service::TokenService;
    use crate::db::service_token_models::ServiceToken;
    use async_trait::async_trait;
    use chrono::Utc;
    use std::sync::Mutex;

    #[derive(Default)]
    struct StubTokens(Mutex<Vec<ServiceToken>>);

    #[async_trait]
    impl ServiceTokenRepository for StubTokens {
        async fn limit_unlimited_pat(
            &self,
            _: &str,
            _: &[crate::auth::authorization::Grant],
            _: Option<&[String]>,
            _: bool,
        ) -> Result<bool, AppError> {
            unimplemented!()
        }
        async fn create(&self, token: ServiceToken) -> Result<(), AppError> {
            self.0.lock().unwrap().push(token);
            Ok(())
        }
        async fn find_by_hash(&self, token_hash: &str) -> Result<Option<ServiceToken>, AppError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .find(|t| t.token_hash == token_hash)
                .cloned())
        }
        async fn find_by_name(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn find_by_id(&self, _: &str) -> Result<Option<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn list_all(&self) -> Result<Vec<ServiceToken>, AppError> {
            unreachable!()
        }
        async fn deactivate(&self, _: &str) -> Result<(), AppError> {
            unreachable!()
        }
        async fn touch_last_used(&self, _: &str) -> Result<(), AppError> {
            Ok(())
        }
        async fn check_scope_overlap(
            &self,
            _: &[String],
            _: Option<&str>,
        ) -> Result<bool, AppError> {
            unreachable!()
        }
        async fn set_active(&self, _: &str, _: bool) -> Result<(), AppError> {
            unreachable!()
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
        async fn delete_pat(&self, _: &str, _: &str) -> Result<(), AppError> {
            unreachable!()
        }
    }

    fn make_token(
        raw: &str,
        token_type: &str,
        user_id: Option<&str>,
        can_write: bool,
    ) -> ServiceToken {
        ServiceToken {
            id: uuid::Uuid::new_v4().to_string(),
            name: format!("{token_type}-tok"),
            token_hash: TokenService::hash_token(raw),
            allowed_scopes: vec!["*".into()],
            token_type: token_type.into(),
            user_id: user_id.map(Into::into),
            can_write,
            access_levels: None,
            grants: None,
            created_by: "admin".into(),
            created_at: Utc::now(),
            last_used_at: None,
            is_active: true,
        }
    }

    #[tokio::test]
    async fn resolve_service_token_rejects_user_and_machine_pats() {
        let repo = StubTokens::default();
        repo.create(make_token("svc-secret", "service", None, true))
            .await
            .unwrap();
        repo.create(make_token("machine-pat", "pat", None, true))
            .await
            .unwrap();
        repo.create(make_token("user-pat", "pat", Some("alice"), true))
            .await
            .unwrap();

        let svc = resolve_service_token(&repo, None, "svc-secret")
            .await
            .unwrap();
        assert_eq!(svc.name, "service-tok");
        assert!(svc.can_write);

        for pat in ["machine-pat", "user-pat"] {
            let err = resolve_service_token(&repo, None, pat).await;
            assert!(
                matches!(err, Err(AppError::Auth(_))),
                "PAT '{pat}' must be rejected as a service token"
            );
        }
    }
}
