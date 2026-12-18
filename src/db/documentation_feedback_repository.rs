use async_trait::async_trait;

use crate::db::documentation_feedback_models::{
    DocumentationFeedback, DocumentationFeedbackKind, DocumentationFeedbackStatus, SyncReference,
};
use crate::error::AppError;

#[derive(Debug, Clone, Default)]
pub struct DocumentationFeedbackListParams {
    pub query: Option<String>,
    pub kind: Option<DocumentationFeedbackKind>,
    pub status: Option<DocumentationFeedbackStatus>,
    /// Filter to items with a delivery to this source id.
    pub delivery_source_id: Option<String>,
    pub page: u64,
    pub per_page: u64,
}

#[derive(Debug, Clone)]
pub struct DocumentationFeedbackPage {
    pub items: Vec<DocumentationFeedback>,
    pub total: u64,
    pub page: u64,
    pub per_page: u64,
}

#[async_trait]
pub trait DocumentationFeedbackRepository: Send + Sync {
    async fn create(&self, feedback: DocumentationFeedback) -> Result<(), AppError>;
    async fn find_by_id(&self, id: &str) -> Result<Option<DocumentationFeedback>, AppError>;
    async fn search(
        &self,
        query: &str,
        kind: Option<DocumentationFeedbackKind>,
        status: Option<DocumentationFeedbackStatus>,
        limit: usize,
        created_by: Option<&str>,
    ) -> Result<Vec<DocumentationFeedback>, AppError>;
    async fn list(
        &self,
        params: DocumentationFeedbackListParams,
    ) -> Result<DocumentationFeedbackPage, AppError>;
    async fn resolve(&self, id: &str, resolution_note: Option<String>) -> Result<(), AppError>;
    async fn mark_duplicate(
        &self,
        id: &str,
        duplicate_of: &str,
        resolution_note: Option<String>,
    ) -> Result<(), AppError>;

    async fn find_by_delivery_id(
        &self,
        delivery_id: &str,
    ) -> Result<Option<DocumentationFeedback>, AppError>;

    /// Store `feedback` only if its stored revision is still
    /// `feedback.revision`, bumping it. Returns `false` when someone else
    /// changed the item in the meantime.
    async fn save_if_unchanged(&self, feedback: DocumentationFeedback) -> Result<bool, AppError>;

    /// Reopen `in_progress` and `in_review` items claimed before `cutoff`
    /// (abandoned deliveries): set them back to `open`, clear the claim and
    /// cancel their pending deliveries. Returns how many were reopened.
    async fn reopen_stale_claims(
        &self,
        cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64, AppError>;

    /// Where the last delivery-completing sync of `source_id` stopped.
    async fn last_sync_reference(&self, source_id: &str)
        -> Result<Option<SyncReference>, AppError>;

    /// Store where a sync of `source_id` stopped, replacing the previous one.
    async fn record_sync_reference(
        &self,
        source_id: &str,
        reference: SyncReference,
        recorded_by: &str,
    ) -> Result<(), AppError>;
}

/// Last sync reference of one source, in `source_sync_references`.
#[cfg(feature = "ssr")]
#[derive(serde::Serialize, serde::Deserialize)]
struct SourceSyncReference {
    source_id: String,
    reference: SyncReference,
    recorded_by: String,
    #[serde(with = "crate::db::bson_datetime")]
    recorded_at: chrono::DateTime<chrono::Utc>,
}

#[cfg(feature = "ssr")]
pub struct MongoDocumentationFeedbackRepository {
    collection: mongodb::Collection<DocumentationFeedback>,
    sync_references: mongodb::Collection<SourceSyncReference>,
}

#[cfg(feature = "ssr")]
impl MongoDocumentationFeedbackRepository {
    pub fn new(db: &mongodb::Database) -> Self {
        Self {
            collection: db.collection("documentation_feedback"),
            sync_references: db.collection("source_sync_references"),
        }
    }
}

#[cfg(feature = "ssr")]
#[async_trait]
impl DocumentationFeedbackRepository for MongoDocumentationFeedbackRepository {
    async fn create(&self, feedback: DocumentationFeedback) -> Result<(), AppError> {
        self.collection
            .insert_one(feedback)
            .await
            .map_err(|e| AppError::Database(format!("insert documentation_feedback: {e}")))?;
        Ok(())
    }

    async fn find_by_id(&self, id: &str) -> Result<Option<DocumentationFeedback>, AppError> {
        self.collection
            .find_one(mongodb::bson::doc! { "id": id })
            .await
            .map_err(|e| AppError::Database(format!("find documentation_feedback by id: {e}")))
    }

    async fn search(
        &self,
        query: &str,
        kind: Option<DocumentationFeedbackKind>,
        status: Option<DocumentationFeedbackStatus>,
        limit: usize,
        created_by: Option<&str>,
    ) -> Result<Vec<DocumentationFeedback>, AppError> {
        use futures::TryStreamExt;

        let filter = build_filter(Some(query), kind, status, created_by, None);
        let cursor = self
            .collection
            .find(filter)
            .sort(mongodb::bson::doc! { "created_at": -1 })
            .limit(limit.clamp(1, 50) as i64)
            .await
            .map_err(|e| AppError::Database(format!("search documentation_feedback: {e}")))?;

        cursor
            .try_collect()
            .await
            .map_err(|e| AppError::Database(format!("collect documentation_feedback search: {e}")))
    }

    async fn list(
        &self,
        params: DocumentationFeedbackListParams,
    ) -> Result<DocumentationFeedbackPage, AppError> {
        use futures::TryStreamExt;

        const MAX_PER_PAGE: u64 = 100;
        let per_page = params.per_page.clamp(1, MAX_PER_PAGE);
        let skip = params.page * per_page;
        let filter = build_filter(
            params.query.as_deref(),
            params.kind,
            params.status,
            None,
            params.delivery_source_id.as_deref(),
        );

        let total = self
            .collection
            .count_documents(filter.clone())
            .await
            .map_err(|e| AppError::Database(format!("count documentation_feedback: {e}")))?;

        let cursor = self
            .collection
            .find(filter)
            .sort(mongodb::bson::doc! { "created_at": -1 })
            .skip(skip)
            .limit(per_page as i64)
            .await
            .map_err(|e| AppError::Database(format!("list documentation_feedback: {e}")))?;

        let items = cursor
            .try_collect()
            .await
            .map_err(|e| AppError::Database(format!("collect documentation_feedback list: {e}")))?;

        Ok(DocumentationFeedbackPage {
            items,
            total,
            page: params.page,
            per_page,
        })
    }

    async fn resolve(&self, id: &str, resolution_note: Option<String>) -> Result<(), AppError> {
        let result = self
            .collection
            .update_one(
                mongodb::bson::doc! { "id": id },
                mongodb::bson::doc! {
                    "$set": {
                        "status": "resolved",
                        "resolution_note": resolution_note,
                    },
                    "$inc": { "revision": 1 },
                },
            )
            .await
            .map_err(|e| AppError::Database(format!("resolve documentation_feedback: {e}")))?;

        if result.matched_count == 0 {
            return Err(AppError::NotFound(format!(
                "Documentation feedback '{id}' not found"
            )));
        }

        Ok(())
    }

    async fn mark_duplicate(
        &self,
        id: &str,
        duplicate_of: &str,
        resolution_note: Option<String>,
    ) -> Result<(), AppError> {
        let result = self
            .collection
            .update_one(
                mongodb::bson::doc! { "id": id },
                mongodb::bson::doc! {
                    "$set": {
                        "status": "resolved",
                        "duplicate_of": duplicate_of,
                        "resolution_note": resolution_note,
                    },
                    "$inc": { "revision": 1 },
                },
            )
            .await
            .map_err(|e| {
                AppError::Database(format!("mark documentation_feedback duplicate: {e}"))
            })?;

        if result.matched_count == 0 {
            return Err(AppError::NotFound(format!(
                "Documentation feedback '{id}' not found"
            )));
        }

        Ok(())
    }

    async fn find_by_delivery_id(
        &self,
        delivery_id: &str,
    ) -> Result<Option<DocumentationFeedback>, AppError> {
        self.collection
            .find_one(mongodb::bson::doc! { "deliveries.id": delivery_id })
            .await
            .map_err(|e| AppError::Database(format!("find documentation_feedback delivery: {e}")))
    }

    async fn save_if_unchanged(
        &self,
        mut feedback: DocumentationFeedback,
    ) -> Result<bool, AppError> {
        let expected = feedback.revision;
        feedback.revision = expected + 1;
        let result = self
            .collection
            .replace_one(
                mongodb::bson::doc! { "id": &feedback.id, "revision": expected },
                feedback,
            )
            .await
            .map_err(|e| AppError::Database(format!("save documentation_feedback: {e}")))?;
        Ok(result.matched_count == 1)
    }

    async fn reopen_stale_claims(
        &self,
        cutoff: chrono::DateTime<chrono::Utc>,
    ) -> Result<u64, AppError> {
        use mongodb::bson::{doc, DateTime};

        let cutoff = DateTime::from_millis(cutoff.timestamp_millis());
        let result = self
            .collection
            .update_many(
                doc! {
                    "status": { "$in": ["in_progress", "in_review"] },
                    "claimed_at": { "$lt": cutoff },
                },
                doc! {
                    "$set": { "status": "open", "deliveries.$[pending].status": "cancelled" },
                    "$unset": { "claimed_by": "", "claimed_at": "" },
                    "$inc": { "revision": 1 },
                },
            )
            .array_filters(vec![doc! { "pending.status": "pending" }])
            .await
            .map_err(|e| {
                AppError::Database(format!("reopen_stale_claims documentation_feedback: {e}"))
            })?;

        Ok(result.modified_count)
    }

    async fn last_sync_reference(
        &self,
        source_id: &str,
    ) -> Result<Option<SyncReference>, AppError> {
        let stored = self
            .sync_references
            .find_one(mongodb::bson::doc! { "source_id": source_id })
            .await
            .map_err(|e| AppError::Database(format!("find source_sync_reference: {e}")))?;
        Ok(stored.map(|s| s.reference))
    }

    async fn record_sync_reference(
        &self,
        source_id: &str,
        reference: SyncReference,
        recorded_by: &str,
    ) -> Result<(), AppError> {
        // shortcut: no unique index on source_id; two concurrent first syncs of
        // one source can insert twice and either reference is then read. Add a
        // unique index in a migration if that ever matters.
        self.sync_references
            .replace_one(
                mongodb::bson::doc! { "source_id": source_id },
                SourceSyncReference {
                    source_id: source_id.to_string(),
                    reference,
                    recorded_by: recorded_by.to_string(),
                    recorded_at: chrono::Utc::now(),
                },
            )
            .upsert(true)
            .await
            .map_err(|e| AppError::Database(format!("record source_sync_reference: {e}")))?;
        Ok(())
    }
}

#[cfg(feature = "ssr")]
fn build_filter(
    query: Option<&str>,
    kind: Option<DocumentationFeedbackKind>,
    status: Option<DocumentationFeedbackStatus>,
    created_by: Option<&str>,
    delivery_source_id: Option<&str>,
) -> mongodb::bson::Document {
    use mongodb::bson::{doc, Bson};

    let mut filter_parts = Vec::new();

    if let Some(owner) = created_by {
        filter_parts.push(doc! { "created_by": owner });
    }

    if let Some(source_id) = delivery_source_id {
        filter_parts.push(doc! { "deliveries.source_id": source_id });
    }

    if let Some(kind) = kind {
        filter_parts.push(doc! { "kind": kind.as_str() });
    }

    if let Some(status) = status {
        filter_parts.push(doc! { "status": status.as_str() });
    }

    if let Some(query) = query {
        let trimmed = query.trim();
        if !trimmed.is_empty() {
            let escaped = regex_escape(trimmed);
            filter_parts.push(doc! {
                "$or": [
                    { "id": { "$regex": &escaped, "$options": "i" } },
                    { "title": { "$regex": &escaped, "$options": "i" } },
                    { "summary": { "$regex": &escaped, "$options": "i" } },
                    { "related_resources": { "$elemMatch": { "$regex": &escaped, "$options": "i" } } },
                    { "search_queries": { "$elemMatch": { "$regex": &escaped, "$options": "i" } } },
                    { "user_goal": { "$regex": &escaped, "$options": "i" } },
                    { "missing_information": { "$regex": &escaped, "$options": "i" } },
                    { "impact": { "$regex": &escaped, "$options": "i" } },
                    { "suggested_target_resource": { "$regex": &escaped, "$options": "i" } },
                    { "target_resource_uri": { "$regex": &escaped, "$options": "i" } },
                    { "problem_summary": { "$regex": &escaped, "$options": "i" } },
                    { "proposal": { "$regex": &escaped, "$options": "i" } },
                    { "supporting_resources": { "$elemMatch": { "$regex": &escaped, "$options": "i" } } },
                    { "expected_benefit": { "$regex": &escaped, "$options": "i" } },
                    { "created_by": { "$regex": &escaped, "$options": "i" } },
                    { "related_feedback_ids": { "$elemMatch": { "$regex": &escaped, "$options": "i" } } },
                    { "duplicate_of": { "$regex": &escaped, "$options": "i" } }
                ]
            });
        }
    }

    match filter_parts.len() {
        0 => mongodb::bson::Document::new(),
        1 => filter_parts.into_iter().next().unwrap_or_default(),
        _ => doc! { "$and": Bson::Array(filter_parts.into_iter().map(Bson::Document).collect()) },
    }
}

#[cfg(feature = "ssr")]
fn regex_escape(s: &str) -> String {
    let special = [
        '.', '*', '+', '?', '(', ')', '[', ']', '{', '}', '\\', '^', '$', '|',
    ];
    let mut escaped = String::with_capacity(s.len());
    for c in s.chars() {
        if special.contains(&c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "ssr")]
    use super::{build_filter, regex_escape};

    #[cfg(feature = "ssr")]
    #[test]
    fn regex_escape_escapes_special_chars() {
        assert_eq!(regex_escape("docs+(api)"), "docs\\+\\(api\\)");
    }

    /// Regression test for MCP-BUG-1: when created_by is Some, the filter must include
    /// a created_by clause so non-admins only see their own feedback.
    #[cfg(feature = "ssr")]
    #[test]
    fn build_filter_scopes_to_created_by_when_provided() {
        let filter = build_filter(None, None, None, Some("alice@example.com"), None);
        let bson_str = filter.to_string();
        assert!(
            bson_str.contains("created_by") && bson_str.contains("alice@example.com"),
            "filter must contain a created_by constraint: {bson_str}"
        );
    }

    #[cfg(feature = "ssr")]
    #[test]
    fn build_filter_no_created_by_for_admins() {
        let filter = build_filter(None, None, None, None, None);
        let bson_str = filter.to_string();
        assert!(
            !bson_str.contains("created_by"),
            "admin filter must not restrict by created_by: {bson_str}"
        );
    }
}
