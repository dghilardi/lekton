//! Repository for `User` and `RefreshToken` entities.

use async_trait::async_trait;
#[cfg(feature = "ssr")]
use chrono::Utc;

use crate::db::auth_models::{RefreshToken, User, UserAccess};
use crate::error::AppError;

/// Operations for users and refresh tokens.
#[async_trait]
pub trait UserRepository: Send + Sync {
    // ── Users ────────────────────────────────────────────────────────────────

    /// Persist a new user record.
    async fn create_user(&self, user: User) -> Result<(), AppError>;

    /// Find a user by internal ID.
    async fn find_user_by_id(&self, id: &str) -> Result<Option<User>, AppError>;

    /// Find a user by email address.
    async fn find_user_by_email(&self, email: &str) -> Result<Option<User>, AppError>;

    /// Find a user by their provider `sub` + provider type combination.
    async fn find_user_by_provider_sub(
        &self,
        sub: &str,
        provider_type: &str,
    ) -> Result<Option<User>, AppError>;

    /// Update `last_login_at` to now.
    async fn touch_last_login(&self, user_id: &str) -> Result<(), AppError>;

    /// List all users (admin endpoint).
    async fn list_users(&self) -> Result<Vec<User>, AppError>;

    /// Atomically replace access only if the flags, administrator status and
    /// assignments still match the account on which authorization was based.
    async fn set_user_access_levels(
        &self,
        expected: &User,
        next: &UserAccess,
        effective: Vec<String>,
    ) -> Result<User, AppError>;

    /// Assign (or clear, with `None`) a user's AI spending plan.
    ///
    /// Separate from [`Self::set_user_access_levels`] because the two answer
    /// different questions — what a user may read, and how much they may spend
    /// — and are administered independently.
    async fn set_user_budget_plan(
        &self,
        user_id: &str,
        plan: Option<String>,
    ) -> Result<(), AppError>;

    /// Update only the pre-computed `effective_access_levels` for a user,
    /// guarded on `assigned_access_levels` still matching `expected_assigned`.
    /// Returns `false` if the user's assignments changed concurrently so the
    /// background recompute job can never overwrite a concurrent revocation.
    async fn update_user_effective_levels(
        &self,
        user_id: &str,
        expected_assigned: &[String],
        effective: Vec<String>,
    ) -> Result<bool, AppError>;

    /// List all users that have `level_name` in their `assigned_access_levels`.
    /// Used by the background cascade-recompute job to find affected users.
    async fn list_users_with_assigned_level(&self, level_name: &str)
        -> Result<Vec<User>, AppError>;

    // ── Refresh tokens ───────────────────────────────────────────────────────

    /// Store a new refresh token.
    async fn create_refresh_token(&self, token: RefreshToken) -> Result<(), AppError>;

    /// Look up a token record by its hash.
    async fn find_refresh_token_by_hash(
        &self,
        hash: &str,
    ) -> Result<Option<RefreshToken>, AppError>;

    /// Mark a single token as revoked (soft-delete).
    async fn revoke_refresh_token(&self, token_id: &str) -> Result<(), AppError>;

    /// Revoke all active tokens for a user (used on admin disable or forced logout).
    async fn revoke_all_user_tokens(&self, user_id: &str) -> Result<(), AppError>;

    /// Revoke every still-active token in a rotation family. Used for
    /// reuse-detection: presenting an already-rotated token kills the whole
    /// chain rather than just the reused token.
    async fn revoke_refresh_token_family(&self, family_id: &str) -> Result<(), AppError>;
}

// ── MongoDB implementation ────────────────────────────────────────────────────

#[cfg(feature = "ssr")]
pub struct MongoUserRepository {
    users: mongodb::Collection<User>,
    refresh_tokens: mongodb::Collection<RefreshToken>,
}

#[cfg(feature = "ssr")]
impl MongoUserRepository {
    pub fn new(db: &mongodb::Database) -> Self {
        Self {
            users: db.collection("users"),
            refresh_tokens: db.collection("refresh_tokens"),
        }
    }
}

#[cfg(feature = "ssr")]
#[async_trait]
impl UserRepository for MongoUserRepository {
    // ── Users ────────────────────────────────────────────────────────────────

    async fn create_user(&self, user: User) -> Result<(), AppError> {
        self.users.insert_one(&user).await?;
        Ok(())
    }

    async fn find_user_by_id(&self, id: &str) -> Result<Option<User>, AppError> {
        use mongodb::bson::doc;
        Ok(self.users.find_one(doc! { "id": id }).await?)
    }

    async fn find_user_by_email(&self, email: &str) -> Result<Option<User>, AppError> {
        use mongodb::bson::doc;
        Ok(self.users.find_one(doc! { "email": email }).await?)
    }

    async fn find_user_by_provider_sub(
        &self,
        sub: &str,
        provider_type: &str,
    ) -> Result<Option<User>, AppError> {
        use mongodb::bson::doc;
        Ok(self
            .users
            .find_one(doc! { "provider_sub": sub, "provider_type": provider_type })
            .await?)
    }

    async fn touch_last_login(&self, user_id: &str) -> Result<(), AppError> {
        use mongodb::bson::doc;

        let now = bson::DateTime::from_millis(Utc::now().timestamp_millis());
        self.users
            .update_one(
                doc! { "id": user_id },
                doc! { "$set": { "last_login_at": now } },
            )
            .await?;
        Ok(())
    }

    async fn list_users(&self) -> Result<Vec<User>, AppError> {
        use futures::TryStreamExt;

        let mut cursor = self.users.find(mongodb::bson::doc! {}).await?;
        let mut users = Vec::new();
        while let Some(u) = cursor.try_next().await? {
            users.push(u);
        }
        Ok(users)
    }

    async fn set_user_access_levels(
        &self,
        expected: &User,
        next: &UserAccess,
        effective: Vec<String>,
    ) -> Result<User, AppError> {
        use mongodb::{bson::doc, options::ReturnDocument};
        // Legacy records may omit fields that deserialize to false or [].
        let mut filter = doc! { "id": &expected.id, "is_admin": expected.is_admin };
        for (key, value) in [
            ("can_write", expected.can_write),
            ("can_read_draft", expected.can_read_draft),
            ("can_write_draft", expected.can_write_draft),
        ] {
            if value {
                filter.insert(key, true);
            } else {
                filter.insert(key, doc! {"$in":[false,null]});
            }
        }
        if expected.assigned_access_levels.is_empty() {
            filter.insert("assigned_access_levels", doc! {"$in":[[],null]});
        } else {
            filter.insert(
                "assigned_access_levels",
                expected.assigned_access_levels.clone(),
            );
        }
        let mut fields =
            bson::serialize_to_document(next).map_err(|e| AppError::Database(e.to_string()))?;
        fields.insert("effective_access_levels", effective);
        self.users
            .find_one_and_update(filter, doc! {"$set":fields})
            .return_document(ReturnDocument::After)
            .await?
            .ok_or_else(|| AppError::Conflict("Account changed. Reload before saving.".into()))
    }

    async fn set_user_budget_plan(
        &self,
        user_id: &str,
        plan: Option<String>,
    ) -> Result<(), AppError> {
        use mongodb::bson::doc;

        let value = match plan {
            Some(name) => bson::Bson::String(name),
            None => bson::Bson::Null,
        };
        let result = self
            .users
            .update_one(
                doc! { "id": user_id },
                doc! { "$set": { "budget_plan": value } },
            )
            .await
            .map_err(|e| AppError::Database(format!("mongo set budget_plan: {e}")))?;

        if result.matched_count == 0 {
            return Err(AppError::NotFound(format!("user '{user_id}' not found")));
        }
        Ok(())
    }

    async fn update_user_effective_levels(
        &self,
        user_id: &str,
        expected_assigned: &[String],
        effective: Vec<String>,
    ) -> Result<bool, AppError> {
        use mongodb::bson::doc;

        let expected_bson: Vec<bson::Bson> = expected_assigned
            .iter()
            .cloned()
            .map(bson::Bson::String)
            .collect();
        let effective_bson: Vec<bson::Bson> =
            effective.into_iter().map(bson::Bson::String).collect();

        let result = self
            .users
            .update_one(
                doc! { "id": user_id, "assigned_access_levels": expected_bson },
                doc! { "$set": { "effective_access_levels": effective_bson } },
            )
            .await?;
        Ok(result.matched_count == 1)
    }

    async fn list_users_with_assigned_level(
        &self,
        level_name: &str,
    ) -> Result<Vec<User>, AppError> {
        use futures::TryStreamExt;
        use mongodb::bson::doc;

        let mut cursor = self
            .users
            .find(doc! { "assigned_access_levels": level_name })
            .await?;
        let mut users = Vec::new();
        while let Some(u) = cursor.try_next().await? {
            users.push(u);
        }
        Ok(users)
    }

    // ── Refresh tokens ───────────────────────────────────────────────────────

    async fn create_refresh_token(&self, token: RefreshToken) -> Result<(), AppError> {
        self.refresh_tokens.insert_one(&token).await?;
        Ok(())
    }

    async fn find_refresh_token_by_hash(
        &self,
        hash: &str,
    ) -> Result<Option<RefreshToken>, AppError> {
        use mongodb::bson::doc;
        Ok(self
            .refresh_tokens
            .find_one(doc! { "token_hash": hash })
            .await?)
    }

    async fn revoke_refresh_token(&self, token_id: &str) -> Result<(), AppError> {
        use mongodb::bson::doc;

        let now = bson::DateTime::from_millis(Utc::now().timestamp_millis());
        self.refresh_tokens
            .update_one(
                doc! { "id": token_id },
                doc! { "$set": { "revoked_at": now } },
            )
            .await?;
        Ok(())
    }

    async fn revoke_all_user_tokens(&self, user_id: &str) -> Result<(), AppError> {
        use mongodb::bson::doc;

        let now = bson::DateTime::from_millis(Utc::now().timestamp_millis());
        self.refresh_tokens
            .update_many(
                doc! { "user_id": user_id, "revoked_at": { "$exists": false } },
                doc! { "$set": { "revoked_at": now } },
            )
            .await?;
        Ok(())
    }

    async fn revoke_refresh_token_family(&self, family_id: &str) -> Result<(), AppError> {
        use mongodb::bson::doc;

        // An empty family_id is not a real family (legacy/backfilled records);
        // never revoke across all of them.
        if family_id.is_empty() {
            return Ok(());
        }
        let now = bson::DateTime::from_millis(Utc::now().timestamp_millis());
        self.refresh_tokens
            .update_many(
                doc! { "family_id": family_id, "revoked_at": { "$exists": false } },
                doc! { "$set": { "revoked_at": now } },
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_utils::MockUserRepository;

    fn make_user(id: &str, email: &str) -> User {
        User {
            id: id.to_string(),
            email: email.to_string(),
            name: None,
            provider_sub: format!("sub-{}", id),
            provider_type: "oidc".to_string(),
            is_admin: false,
            assigned_access_levels: vec![],
            effective_access_levels: vec![],
            budget_plan: None,
            can_write: false,
            can_read_draft: false,
            can_write_draft: false,
            created_at: Utc::now(),
            last_login_at: None,
        }
    }

    fn make_token(user_id: &str, hash: &str, valid: bool) -> RefreshToken {
        RefreshToken {
            id: uuid::Uuid::new_v4().to_string(),
            user_id: user_id.to_string(),
            token_hash: hash.to_string(),
            family_id: uuid::Uuid::new_v4().to_string(),
            expires_at: if valid {
                Utc::now() + chrono::Duration::days(30)
            } else {
                Utc::now() - chrono::Duration::seconds(1)
            },
            revoked_at: None,
            created_at: Utc::now(),
        }
    }

    // ── User tests ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn test_create_and_find_user_by_id() {
        let repo = MockUserRepository::default();
        let user = make_user("u1", "a@test.com");
        repo.create_user(user.clone()).await.unwrap();

        let found = repo.find_user_by_id("u1").await.unwrap();
        assert!(found.is_some());
        assert_eq!(found.unwrap().email, "a@test.com");
    }

    #[tokio::test]
    async fn test_find_user_not_found() {
        let repo = MockUserRepository::default();
        let found = repo.find_user_by_id("missing").await.unwrap();
        assert!(found.is_none());
    }

    #[tokio::test]
    async fn test_find_user_by_provider_sub() {
        let repo = MockUserRepository::default();
        repo.create_user(make_user("u1", "a@test.com"))
            .await
            .unwrap();

        let found = repo
            .find_user_by_provider_sub("sub-u1", "oidc")
            .await
            .unwrap();
        assert!(found.is_some());

        let not_found = repo
            .find_user_by_provider_sub("sub-u1", "oauth2")
            .await
            .unwrap();
        assert!(not_found.is_none());
    }

    #[tokio::test]
    async fn test_touch_last_login() {
        let repo = MockUserRepository::default();
        repo.create_user(make_user("u1", "a@test.com"))
            .await
            .unwrap();
        assert!(repo
            .find_user_by_id("u1")
            .await
            .unwrap()
            .unwrap()
            .last_login_at
            .is_none());

        repo.touch_last_login("u1").await.unwrap();
        assert!(repo
            .find_user_by_id("u1")
            .await
            .unwrap()
            .unwrap()
            .last_login_at
            .is_some());
    }

    #[tokio::test]
    async fn test_set_and_retrieve_access_levels() {
        let repo = MockUserRepository::default();
        repo.create_user(make_user("u1", "a@test.com"))
            .await
            .unwrap();

        let current = repo.find_user_by_id("u1").await.unwrap().unwrap();
        let mut next = UserAccess::from(&current);
        next.assigned_access_levels = vec!["developer".into()];
        repo.set_user_access_levels(&current, &next, vec!["developer".into(), "internal".into()])
            .await
            .unwrap();
        assert!(matches!(
            repo.set_user_access_levels(&current, &next, vec![]).await,
            Err(AppError::Conflict(_))
        ));

        let user = repo.find_user_by_id("u1").await.unwrap().unwrap();
        assert_eq!(user.assigned_access_levels, vec!["developer"]);
        assert_eq!(user.effective_access_levels, vec!["developer", "internal"]);
    }

    // ── Refresh token tests ───────────────────────────────────────────────────

    #[tokio::test]
    async fn test_find_refresh_token_by_hash() {
        let repo = MockUserRepository::default();
        repo.create_refresh_token(make_token("u1", "hash-abc", true))
            .await
            .unwrap();

        let found = repo.find_refresh_token_by_hash("hash-abc").await.unwrap();
        assert!(found.is_some());
        assert!(found.unwrap().is_valid());
    }

    #[tokio::test]
    async fn test_revoke_refresh_token() {
        let repo = MockUserRepository::default();
        let token = make_token("u1", "hash-xyz", true);
        let token_id = token.id.clone();
        repo.create_refresh_token(token).await.unwrap();

        repo.revoke_refresh_token(&token_id).await.unwrap();
        let found = repo
            .find_refresh_token_by_hash("hash-xyz")
            .await
            .unwrap()
            .unwrap();
        assert!(!found.is_valid());
    }

    #[tokio::test]
    async fn test_revoke_all_user_tokens() {
        let repo = MockUserRepository::default();
        repo.create_refresh_token(make_token("u1", "hash-1", true))
            .await
            .unwrap();
        repo.create_refresh_token(make_token("u1", "hash-2", true))
            .await
            .unwrap();
        repo.create_refresh_token(make_token("u2", "hash-3", true))
            .await
            .unwrap();

        repo.revoke_all_user_tokens("u1").await.unwrap();

        assert!(!repo
            .find_refresh_token_by_hash("hash-1")
            .await
            .unwrap()
            .unwrap()
            .is_valid());
        assert!(!repo
            .find_refresh_token_by_hash("hash-2")
            .await
            .unwrap()
            .unwrap()
            .is_valid());
        // u2's token should be unaffected
        assert!(repo
            .find_refresh_token_by_hash("hash-3")
            .await
            .unwrap()
            .unwrap()
            .is_valid());
    }
}
