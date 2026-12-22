use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::AppError;

/// The service tokens allowed to publish one documentation source.
///
/// Kept apart from [`crate::db::source_models::DocumentSource`]: deleting the
/// curated metadata must not open the source to other tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceTokens {
    pub source_id: String,
    pub token_ids: Vec<String>,
}

#[async_trait]
pub trait SourceTokenRepository: Send + Sync {
    /// Token IDs bound to a source; empty when none was ever bound.
    async fn find(&self, source_id: &str) -> Result<Vec<String>, AppError>;

    async fn list(&self) -> Result<Vec<SourceTokens>, AppError>;

    /// Bind the source to `token_id` alone, only if its tokens are still
    /// exactly `observed`. Returns `false` when someone else changed them.
    async fn claim(
        &self,
        source_id: &str,
        observed: &[String],
        token_id: &str,
    ) -> Result<bool, AppError>;

    async fn add(&self, source_id: &str, token_id: &str) -> Result<(), AppError>;

    async fn remove(&self, source_id: &str, token_id: &str) -> Result<(), AppError>;
}

/// Relies on the unique `source_id` index created by migration 029.
#[cfg(feature = "ssr")]
pub struct MongoSourceTokenRepository {
    collection: mongodb::Collection<SourceTokens>,
}

#[cfg(feature = "ssr")]
impl MongoSourceTokenRepository {
    pub fn new(db: &mongodb::Database) -> Self {
        Self {
            collection: db.collection("source_tokens"),
        }
    }
}

#[cfg(feature = "ssr")]
#[async_trait]
impl SourceTokenRepository for MongoSourceTokenRepository {
    async fn find(&self, source_id: &str) -> Result<Vec<String>, AppError> {
        Ok(self
            .collection
            .find_one(mongodb::bson::doc! { "source_id": source_id })
            .await?
            .map(|row| row.token_ids)
            .unwrap_or_default())
    }

    async fn list(&self) -> Result<Vec<SourceTokens>, AppError> {
        use futures::TryStreamExt;
        Ok(self
            .collection
            .find(Default::default())
            .await?
            .try_collect()
            .await?)
    }

    async fn claim(
        &self,
        source_id: &str,
        observed: &[String],
        token_id: &str,
    ) -> Result<bool, AppError> {
        use mongodb::bson::doc;
        // A row with other tokens does not match, so the upsert tries to
        // insert a second one and the unique index refuses it.
        let result = self
            .collection
            .update_one(
                doc! { "source_id": source_id, "token_ids": observed },
                doc! { "$set": { "token_ids": [token_id] } },
            )
            .upsert(true)
            .await;
        match result {
            Ok(_) => Ok(true),
            Err(e) if e.to_string().contains("E11000") => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    async fn add(&self, source_id: &str, token_id: &str) -> Result<(), AppError> {
        use mongodb::bson::doc;
        self.collection
            .update_one(
                doc! { "source_id": source_id },
                doc! { "$addToSet": { "token_ids": token_id } },
            )
            .upsert(true)
            .await?;
        Ok(())
    }

    async fn remove(&self, source_id: &str, token_id: &str) -> Result<(), AppError> {
        use mongodb::bson::doc;
        self.collection
            .update_one(
                doc! { "source_id": source_id },
                doc! { "$pull": { "token_ids": token_id } },
            )
            .await?;
        Ok(())
    }
}
