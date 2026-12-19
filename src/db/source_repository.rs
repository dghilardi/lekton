use async_trait::async_trait;

use crate::db::source_models::{DocumentSource, Maintainer};
use crate::error::AppError;

/// Persistence for admin-curated [`DocumentSource`] metadata.
#[async_trait]
pub trait DocumentSourceRepository: Send + Sync {
    /// Create or update the metadata for a source, keyed by `id`.
    ///
    /// `created_at` is preserved on update; `updated_at` is taken from the
    /// supplied record.
    async fn upsert(&self, source: DocumentSource) -> Result<(), AppError>;

    /// Update descriptive fields only. Merge external contacts with the
    /// linked users present at write time, including concurrent admin edits.
    async fn save_details(
        &self,
        id: &str,
        display_name: Option<String>,
        description: Option<String>,
        contacts: Vec<Maintainer>,
        discovered_without_metadata: bool,
    ) -> Result<(), AppError>;

    /// Fetch the metadata for a single source id.
    async fn find_by_id(&self, id: &str) -> Result<Option<DocumentSource>, AppError>;

    /// List metadata ordered by id, optionally limited to exact source IDs.
    async fn list(&self, ids: Option<&[String]>) -> Result<Vec<DocumentSource>, AppError>;

    /// Remove the metadata for a source id (does not touch its documents).
    async fn delete(&self, id: &str) -> Result<(), AppError>;
}

#[cfg(feature = "ssr")]
pub struct MongoDocumentSourceRepository {
    collection: mongodb::Collection<DocumentSource>,
}

#[cfg(feature = "ssr")]
impl MongoDocumentSourceRepository {
    pub fn new(db: &mongodb::Database) -> Self {
        Self {
            collection: db.collection("document_sources"),
        }
    }
}

#[cfg(feature = "ssr")]
#[async_trait]
impl DocumentSourceRepository for MongoDocumentSourceRepository {
    async fn upsert(&self, source: DocumentSource) -> Result<(), AppError> {
        use mongodb::bson::{doc, serialize_to_bson, DateTime};
        use mongodb::options::UpdateOptions;

        let maintainers = serialize_to_bson(&source.maintainers)
            .map_err(|e| AppError::Database(format!("serialize maintainers: {e}")))?;
        let created_at = DateTime::from_millis(source.created_at.timestamp_millis());
        let updated_at = DateTime::from_millis(source.updated_at.timestamp_millis());

        // `$set` the mutable metadata; `$setOnInsert` keeps `created_at` stable
        // across updates so we never need a read-before-write.
        let update = doc! {
            "$set": {
                "display_name": source.display_name,
                "repo_url": source.repo_url,
                "mainline_branch": source.mainline_branch,
                "maintainers": maintainers,
                "description": source.description,
                "review_enabled": source.review_enabled,
                "updated_at": updated_at,
            },
            "$setOnInsert": {
                "id": &source.id,
                "created_at": created_at,
            },
        };

        self.collection
            .update_one(doc! { "id": &source.id }, update)
            .with_options(UpdateOptions::builder().upsert(true).build())
            .await
            .map_err(|e| AppError::Database(format!("upsert document_source: {e}")))?;
        Ok(())
    }

    async fn save_details(
        &self,
        id: &str,
        display_name: Option<String>,
        description: Option<String>,
        contacts: Vec<Maintainer>,
        discovered_without_metadata: bool,
    ) -> Result<(), AppError> {
        use mongodb::bson::{doc, serialize_to_bson};
        if contacts.iter().any(|m| m.lekton_user_id.is_some()) {
            return Err(AppError::Forbidden(
                "Linked users require administrator access".into(),
            ));
        }
        let contacts = serialize_to_bson(&contacts)
            .map_err(|e| AppError::Database(format!("serialize external contacts: {e}")))?;
        // Aggregation expressions interpret strings beginning with '$'.
        // All caller-supplied values must remain literal data.
        let update = doc! { "$set": {
            "display_name": { "$literal": display_name },
            "description": { "$literal": description },
            "maintainers": { "$concatArrays": [
                { "$filter": {
                    "input": { "$ifNull": ["$maintainers", []] },
                    "as": "contact",
                    "cond": { "$ne": [{ "$ifNull": ["$$contact.lekton_user_id", null] }, null] }
                } },
                { "$literal": contacts }
            ] },
            "created_at": { "$ifNull": ["$created_at", "$$NOW"] },
            "updated_at": "$$NOW",
        }};
        // An update that observed metadata must not recreate it after a delete.
        let result = self
            .collection
            .update_one(doc! {"id":id}, vec![update])
            .upsert(discovered_without_metadata)
            .await?;
        if result.matched_count == 0 && result.upserted_id.is_none() {
            return Err(AppError::NotFound("Source metadata was removed".into()));
        }
        Ok(())
    }

    async fn find_by_id(&self, id: &str) -> Result<Option<DocumentSource>, AppError> {
        use mongodb::bson::doc;
        self.collection
            .find_one(doc! { "id": id })
            .await
            .map_err(|e| AppError::Database(format!("find document_source by id: {e}")))
    }

    async fn list(&self, ids: Option<&[String]>) -> Result<Vec<DocumentSource>, AppError> {
        use futures::TryStreamExt;
        use mongodb::bson::doc;

        let cursor = self
            .collection
            .find(ids.map_or_else(Default::default, |ids| doc! {"id":{"$in":ids}}))
            .sort(doc! { "id": 1 })
            .await
            .map_err(|e| AppError::Database(format!("list document_sources: {e}")))?;

        cursor
            .try_collect()
            .await
            .map_err(|e| AppError::Database(format!("collect document_sources: {e}")))
    }

    async fn delete(&self, id: &str) -> Result<(), AppError> {
        use mongodb::bson::doc;
        let result = self
            .collection
            .delete_one(doc! { "id": id })
            .await
            .map_err(|e| AppError::Database(format!("delete document_source: {e}")))?;
        if result.deleted_count == 0 {
            return Err(AppError::NotFound("Source metadata was removed".into()));
        }
        Ok(())
    }
}
