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
    User(UserAccessChange),
}

/// Record the graph and which metadata changed, without copying free text.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogChange {
    pub before: Option<Vec<String>>,
    pub after: Option<Vec<String>>,
    pub label_changed: bool,
    pub description_changed: bool,
}

/// Explicit opt-in for each kind of event visible to global auditors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditKind {
    Roles,
    UserAccess,
    Catalog,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AuditFilter {
    pub kind: Option<AuditKind>,
    pub actor_id: Option<String>,
    pub target_user_id: Option<String>,
    pub target_level: Option<String>,
    pub request_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditRecord {
    #[serde(with = "crate::db::bson_datetime")]
    pub timestamp: DateTime<Utc>,
    pub request_id: String,
    pub actor_id: String,
    pub channel: String,
    pub outcome: Outcome,
    #[serde(flatten)]
    pub details: AuditDetails,
}

/// Decode by action even when a refusal has no change payload. Never
/// forward a raw database document or infer the action from the target.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action")]
pub enum AuditDetails {
    #[serde(rename = "users.assign_roles")]
    Roles {
        target_user_id: String,
        change: Option<RoleChange>,
    },
    #[serde(rename = "users.manage_access")]
    UserAccess {
        target_user_id: String,
        change: Option<UserAccessChange>,
    },
    #[serde(rename = "access_levels.manage")]
    Catalog {
        target_level: String,
        operation: CatalogOperation,
        change: Option<CatalogChange>,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UserAccessChange {
    pub before: UserAccess,
    pub after: UserAccess,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditPage<T = AuditEvent> {
    pub events: Vec<T>,
    pub next: Option<String>,
}

#[async_trait]
pub trait AuditRepository: Send + Sync {
    async fn append(&self, event: AuditEvent) -> Result<(), AppError>;

    async fn append_access(&self, event: AccessEvent) -> Result<(), AppError>;

    async fn history(
        &self,
        filter: AuditFilter,
        before: Option<String>,
    ) -> Result<AuditPage<AuditRecord>, AppError>;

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
        self.query(
            AuditFilter {
                kind: Some(AuditKind::Roles),
                actor_id,
                target_user_id,
                request_id,
                target_level: None,
            },
            before,
        )
        .await
    }

    async fn history(
        &self,
        filter: AuditFilter,
        before: Option<String>,
    ) -> Result<AuditPage<AuditRecord>, AppError> {
        self.query(filter, before).await
    }
}

#[cfg(feature = "ssr")]
impl MongoAuditRepository {
    async fn query<T: serde::de::DeserializeOwned>(
        &self,
        query: AuditFilter,
        before: Option<String>,
    ) -> Result<AuditPage<T>, AppError> {
        use bson::{doc, Document};
        use futures::TryStreamExt;
        const PAGE: usize = 25;
        let mut filter = match query.kind {
            Some(AuditKind::Roles) => doc! {"action":"users.assign_roles"},
            Some(AuditKind::UserAccess) => doc! {"action":"users.manage_access"},
            Some(AuditKind::Catalog) => doc! {"action":"access_levels.manage"},
            None => {
                doc! {"action":{"$in":["users.assign_roles","users.manage_access","access_levels.manage"]}}
            }
        };
        for (key, value) in [
            ("actor_id", query.actor_id),
            ("target_user_id", query.target_user_id),
            ("target_level", query.target_level),
            ("request_id", query.request_id),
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
    fn action_distinguishes_denied_user_events_without_payloads() {
        let row = |action: &str| {
            bson::doc! {
                "timestamp": bson::DateTime::now(), "actor_id":"admin", "channel":"web",
                "target_user_id":"staff", "request_id":"r1", "outcome":"denied", "action":action,
                "private_field":"not for the API"
            }
        };
        let access: AuditRecord =
            bson::deserialize_from_document(row("users.manage_access")).unwrap();
        assert!(matches!(
            access.details,
            AuditDetails::UserAccess { change: None, .. }
        ));
        let json = serde_json::to_value(access).unwrap();
        assert!(json.get("private_field").is_none());
        assert_eq!(json["action"], "users.manage_access");
        let roles: AuditRecord =
            bson::deserialize_from_document(row("users.assign_roles")).unwrap();
        assert!(matches!(
            roles.details,
            AuditDetails::Roles { change: None, .. }
        ));
        assert!(bson::deserialize_from_document::<AuditRecord>(row("other")).is_err());
    }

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
