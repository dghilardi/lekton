//! One assignment set per principal, keyed by `user:<id>`. A revision prevents
//! stale edits from restoring revoked roles.
use crate::auth::authorization::{Grant, Scope};
use crate::error::AppError;
use async_trait::async_trait;
#[cfg(feature = "ssr")]
use mongodb::{bson::doc, Collection};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assignments {
    pub revision: i64,
    pub grants: Vec<Grant>,
}

#[async_trait]
pub trait RoleRepository: Send + Sync {
    async fn for_user(&self, user_id: &str) -> Result<Assignments, AppError>;

    /// Returns false if the revision changed. Refuses an inactive grant unless
    /// it is already stored (see [`Grant::can_be_saved`]). Empty assignment
    /// sets retain their revision, including after the last grant has been
    /// revoked.
    async fn replace_for_user(
        &self,
        user_id: &str,
        expected_revision: i64,
        grants: Vec<Grant>,
    ) -> Result<bool, AppError>;

    /// IDs of the users holding any grant, active or expired, on `scope`.
    async fn holders(&self, scope: &Scope) -> Result<Vec<String>, AppError>;
}

#[cfg(feature = "ssr")]
pub struct MongoRoleRepository {
    assignments: Collection<Assignments>,
}

#[cfg(feature = "ssr")]
impl MongoRoleRepository {
    pub fn new(db: &mongodb::Database) -> Self {
        Self {
            assignments: db.collection("role_assignments"),
        }
    }
}

#[cfg(feature = "ssr")]
#[async_trait]
impl RoleRepository for MongoRoleRepository {
    async fn for_user(&self, user_id: &str) -> Result<Assignments, AppError> {
        Ok(self
            .assignments
            .find_one(doc! {"_id": format!("user:{user_id}")})
            .await?
            .unwrap_or_default())
    }

    async fn replace_for_user(
        &self,
        user_id: &str,
        expected_revision: i64,
        grants: Vec<Grant>,
    ) -> Result<bool, AppError> {
        let invalid = || AppError::BadRequest("Invalid role assignment".into());
        if user_id.trim().is_empty() || expected_revision < 0 {
            return Err(invalid());
        }
        if !grants.iter().all(|g| g.can_be_saved(&[])) {
            // The write below matches this revision, so what it holds is current.
            let stored = self.for_user(user_id).await?;
            if stored.revision != expected_revision {
                return Ok(false);
            }
            if !grants.iter().all(|g| g.can_be_saved(&stored.grants)) {
                return Err(invalid());
            }
        }
        let revision = expected_revision
            .checked_add(1)
            .ok_or_else(|| AppError::BadRequest("Invalid role revision".into()))?;
        let key = format!("user:{user_id}");
        let assignments = Assignments { revision, grants };
        if expected_revision == 0 {
            // Only insert when the principal does not exist. Matching on _id
            // alone lets concurrent first writers observe a stale revision.
            let initial = bson::serialize_to_document(&assignments)
                .map_err(|e| AppError::Database(e.to_string()))?;
            match self
                .assignments
                .update_one(doc! {"_id": key}, doc! {"$setOnInsert": initial})
                .upsert(true)
                .await
            {
                Ok(result) => return Ok(result.upserted_id.is_some()),
                // Concurrent first-writers can collide on the unique `_id` index.
                Err(e) if e.to_string().contains("E11000") => return Ok(false),
                Err(e) => return Err(e.into()),
            }
        }
        let result = self
            .assignments
            .replace_one(
                doc! {"_id": key, "revision": expected_revision},
                assignments,
            )
            .await?;
        Ok(result.matched_count == 1)
    }

    async fn holders(&self, scope: &Scope) -> Result<Vec<String>, AppError> {
        use futures::TryStreamExt;
        let fields =
            bson::serialize_to_document(scope).map_err(|e| AppError::Database(e.to_string()))?;
        let mut matcher = bson::Document::new();
        for (key, value) in fields {
            matcher.insert(format!("scope.{key}"), value);
        }
        let ids: Vec<bson::Document> = self
            .assignments
            .clone_with_type::<bson::Document>()
            .find(doc! {"grants": {"$elemMatch": matcher}})
            .projection(doc! {"_id": 1})
            .await?
            .try_collect()
            .await?;
        Ok(ids
            .iter()
            .filter_map(|d| d.get_str("_id").ok()?.strip_prefix("user:"))
            .map(str::to_owned)
            .collect())
    }
}
