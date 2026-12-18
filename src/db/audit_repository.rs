//! Administrative audit records. Keep payloads typed so credentials and raw
//! request bodies cannot accidentally be serialized by a generic logger.
use crate::auth::authorization::Permission;
use crate::db::auth_models::UserAccess;
use crate::db::role_repository::Assignments;
use crate::error::AppError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Denied,
    Rejected,
    Requested,
    Applied,
    Conflict,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditEvent {
    #[serde(with = "crate::db::bson_datetime")]
    pub timestamp: DateTime<Utc>,
    pub request_id: String,
    pub actor_id: String,
    pub channel: String,
    pub action: Permission,
    pub target_user_id: String,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<RoleChange>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleChange {
    pub before: Assignments,
    pub after: Assignments,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Rest,
    Web,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatalogOperation {
    Create,
    Update,
    Delete,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccessEvent {
    #[serde(with = "crate::db::bson_datetime")]
    pub timestamp: DateTime<Utc>,
    pub request_id: String,
    pub actor_id: String,
    pub channel: Channel,
    pub action: Permission,
    #[serde(flatten)]
    pub target: AccessTarget,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<AccessChange>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AccessTarget {
    Catalog {
        target_level: String,
        operation: CatalogOperation,
    },
    User {
        target_user_id: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AccessChange {
    Catalog(CatalogChange),
    User {
        before: UserAccess,
        after: UserAccess,
    },
}

/// Record the graph and which metadata changed, without copying free text.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogChange {
    pub before: Option<Vec<String>>,
    pub after: Option<Vec<String>>,
    pub label_changed: bool,
    pub description_changed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditPage {
    pub events: Vec<AuditEvent>,
    pub next: Option<String>,
}

#[async_trait]
pub trait AuditRepository: Send + Sync {
    async fn append(&self, event: AuditEvent) -> Result<(), AppError>;

    async fn append_access(&self, event: AccessEvent) -> Result<(), AppError>;

    async fn role_history(
        &self,
        actor_id: Option<String>,
        target_user_id: Option<String>,
        request_id: Option<String>,
        before: Option<String>,
    ) -> Result<AuditPage, AppError>;
}

#[cfg(feature = "ssr")]
pub struct MongoAuditRepository {
    events: mongodb::Collection<AuditEvent>,
}

#[cfg(feature = "ssr")]
impl MongoAuditRepository {
    pub fn new(db: &mongodb::Database) -> Self {
        Self {
            events: db.collection("audit_events"),
        }
    }
}

#[cfg(feature = "ssr")]
#[async_trait]
impl AuditRepository for MongoAuditRepository {
    async fn append(&self, event: AuditEvent) -> Result<(), AppError> {
        self.events.insert_one(event).await?;
        Ok(())
    }

    async fn append_access(&self, event: AccessEvent) -> Result<(), AppError> {
        self.events
            .clone_with_type::<AccessEvent>()
            .insert_one(event)
            .await?;
        Ok(())
    }

    async fn role_history(
        &self,
        actor_id: Option<String>,
        target_user_id: Option<String>,
        request_id: Option<String>,
        before: Option<String>,
    ) -> Result<AuditPage, AppError> {
        use bson::{doc, Document};
        use futures::TryStreamExt;
        const PAGE: usize = 25;
        let mut filter = doc! { "action": "users.assign_roles" };
        for (key, value) in [
            ("actor_id", actor_id),
            ("target_user_id", target_user_id),
            ("request_id", request_id),
        ] {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                filter.insert(key, value);
            }
        }
        // Mongo stores milliseconds. An intent and its outcome can share
        // their timestamp, so page on the same pair used for the sort.
        if let Some(cursor) = before {
            let (time, id) = parse_cursor(&cursor)
                .ok_or_else(|| AppError::BadRequest("Invalid audit cursor".into()))?;
            filter.insert(
                "$or",
                vec![
                    doc! {"timestamp": {"$lt": time}},
                    doc! {"timestamp": time, "_id": {"$lt": id}},
                ],
            );
        }
        let mut rows: Vec<Document> = self
            .events
            .clone_with_type::<Document>()
            .find(filter)
            .sort(doc! {"timestamp": -1, "_id": -1})
            .limit(PAGE as i64 + 1)
            .await?
            .try_collect()
            .await?;
        let next = if rows.len() > PAGE {
            rows.truncate(PAGE);
            let last = &rows[PAGE - 1];
            let id = last
                .get_object_id("_id")
                .map_err(|e| AppError::Database(e.to_string()))?;
            let time = last
                .get_datetime("timestamp")
                .map_err(|e| AppError::Database(e.to_string()))?;
            Some(format!("{}:{}", time.timestamp_millis(), id.to_hex()))
        } else {
            None
        };
        let events = rows
            .into_iter()
            .map(bson::deserialize_from_document)
            .collect::<Result<_, _>>()
            .map_err(|e| AppError::Database(e.to_string()))?;
        Ok(AuditPage { events, next })
    }
}

#[cfg(feature = "ssr")]
fn parse_cursor(cursor: &str) -> Option<(bson::DateTime, bson::oid::ObjectId)> {
    let (time, id) = cursor.split_once(':')?;
    Some((
        bson::DateTime::from_millis(time.parse().ok()?),
        bson::oid::ObjectId::parse_str(id).ok()?,
    ))
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;
    #[test]
    fn cursor_requires_both_sort_keys() {
        let id = bson::oid::ObjectId::new();
        let cursor = format!("42:{id}");
        assert_eq!(
            parse_cursor(&cursor),
            Some((bson::DateTime::from_millis(42), id))
        );
        for bad in ["", "42", "42:", "42:no-id", &format!("NaN:{id}")] {
            assert!(parse_cursor(bad).is_none());
        }
    }
}
