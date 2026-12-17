//! Administrative audit records. Keep payloads typed so credentials and raw
//! request bodies cannot accidentally be serialized by a generic logger.
use crate::auth::authorization::Permission;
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

#[derive(Debug, Serialize, Deserialize)]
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

#[derive(Debug, Serialize, Deserialize)]
pub struct RoleChange {
    pub before: Assignments,
    pub after: Assignments,
}

#[async_trait]
pub trait AuditRepository: Send + Sync {
    async fn append(&self, event: AuditEvent) -> Result<(), AppError>;
}

pub struct MongoAuditRepository {
    events: mongodb::Collection<AuditEvent>,
}

impl MongoAuditRepository {
    pub fn new(db: &mongodb::Database) -> Self {
        Self {
            events: db.collection("audit_events"),
        }
    }
}

#[async_trait]
impl AuditRepository for MongoAuditRepository {
    async fn append(&self, event: AuditEvent) -> Result<(), AppError> {
        self.events.insert_one(event).await?;
        Ok(())
    }
}
