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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FeedbackAction {
    #[serde(rename = "feedback.resolve")]
    Resolve,
    #[serde(rename = "feedback.duplicate")]
    Duplicate,
    #[serde(rename = "feedback.complete_delivery")]
    CompleteDelivery,
    #[serde(rename = "feedback.claim")]
    Claim,
    #[serde(rename = "feedback.add_delivery")]
    AddDelivery,
    #[serde(rename = "feedback.link_delivery")]
    LinkDelivery,
    #[serde(rename = "feedback.cancel_delivery")]
    CancelDelivery,
    #[serde(rename = "feedback.submit")]
    Submit,
    #[serde(rename = "feedback.reopen_stale")]
    ReopenStale,
    #[serde(rename = "feedback.sync_delivery")]
    SyncDelivery,
}

/// Keep feedback text, resolution notes and delivery payloads out of the log.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FeedbackEvent {
    #[serde(with = "crate::db::bson_datetime")]
    pub timestamp: DateTime<Utc>,
    pub request_id: String,
    pub actor_id: String,
    pub channel: String,
    pub outcome: Outcome,
    pub action: FeedbackAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub feedback_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub affected: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceOperation {
    Save,
    Delete,
    /// Let a service token publish the source.
    AddToken,
    RemoveToken,
}

/// Source administration. Keep field values, URLs and contacts out.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceEvent {
    #[serde(with = "crate::db::bson_datetime")]
    pub timestamp: DateTime<Utc>,
    pub request_id: String,
    pub actor_id: String,
    pub channel: Channel,
    pub action: Permission,
    pub operation: SourceOperation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_id: Option<String>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CredentialAction {
    #[serde(rename = "credentials.manage")]
    Manage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialOperation {
    Create,
    Activate,
    Deactivate,
    Delete,
    /// Give a token without limits the limits that keep it working.
    Limit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialKind {
    /// A personal access token linked to a user.
    Pat,
    /// A PAT without a user, used by agents.
    Machine,
    /// A scoped CI service token.
    Service,
}

/// PAT and service token administration. Never store the raw token, its
/// hash, its name or its scopes: only IDs, the kind and the owner.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CredentialEvent {
    #[serde(with = "crate::db::bson_datetime")]
    pub timestamp: DateTime<Utc>,
    pub request_id: String,
    pub actor_id: String,
    pub channel: Channel,
    pub action: CredentialAction,
    pub operation: CredentialOperation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential_kind: Option<CredentialKind>,
    /// The owner of a PAT, so the existing target user filter finds it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_user_id: Option<String>,
    pub outcome: Outcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentOperation {
    Create,
    Update,
}

/// A page saved from the editor or the upload form, or archived. Keep titles
/// and bodies out: only the slug and the page's access level.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContentEvent {
    #[serde(with = "crate::db::bson_datetime")]
    pub timestamp: DateTime<Utc>,
    pub request_id: String,
    pub actor_id: String,
    pub channel: Channel,
    pub action: Permission,
    /// Unknown when the caller may not edit pages at all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<ContentOperation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access_level: Option<String>,
    pub outcome: Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum PublicationOperation {
    Ingest,
    Sync,
    FinalizeRelease,
    PromoteRelease,
    IngestSchema {
        name: Option<String>,
        version: Option<String>,
    },
    IngestPrompt {
        slug: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicationCounts {
    pub saved: usize,
    pub unchanged: usize,
    pub archived: usize,
    pub pending_upload: usize,
    pub archive_candidates: usize,
    pub indexed: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Publication {
    #[serde(flatten)]
    pub operation: PublicationOperation,
    pub source_id: Option<String>,
    pub release: Option<String>,
    pub job_id: Option<String>,
    pub attempt: Option<u32>,
    pub counts: Option<PublicationCounts>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublicationEvent {
    #[serde(with = "crate::db::bson_datetime")]
    pub timestamp: DateTime<Utc>,
    pub request_id: String,
    pub actor_id: String,
    pub channel: Channel,
    pub outcome: Outcome,
    #[serde(flatten)]
    pub details: AuditDetails,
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
    /// Lekton itself, e.g. at startup.
    System,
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
    Feedback,
    Source,
    Credential,
    Content,
    Publication,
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
    #[serde(rename = "sources.manage")]
    Source {
        operation: SourceOperation,
        #[serde(skip_serializing_if = "Option::is_none")]
        source_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        token_id: Option<String>,
    },
    #[serde(rename = "credentials.manage")]
    Credential {
        operation: CredentialOperation,
        #[serde(skip_serializing_if = "Option::is_none")]
        credential_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        credential_kind: Option<CredentialKind>,
        #[serde(skip_serializing_if = "Option::is_none")]
        target_user_id: Option<String>,
    },
    #[serde(rename = "documents.edit")]
    Content {
        #[serde(skip_serializing_if = "Option::is_none")]
        operation: Option<ContentOperation>,
        #[serde(skip_serializing_if = "Option::is_none")]
        slug: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        access_level: Option<String>,
    },
    #[serde(rename = "documents.archive")]
    Archive {
        #[serde(skip_serializing_if = "Option::is_none")]
        slug: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        access_level: Option<String>,
    },
    #[serde(rename = "documents.publish_ci")]
    Publication { publication: Publication },
    // FeedbackAction supplies and validates the action tag for this whole family.
    #[serde(untagged)]
    Feedback {
        action: FeedbackAction,
        #[serde(skip_serializing_if = "Option::is_none")]
        feedback_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        delivery_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        affected: Option<u64>,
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

    async fn append_feedback(&self, _event: FeedbackEvent) -> Result<(), AppError> {
        Err(AppError::Database(
            "Feedback audit storage unavailable".into(),
        ))
    }

    async fn append_source(&self, _event: SourceEvent) -> Result<(), AppError> {
        Err(AppError::Database(
            "Source audit storage unavailable".into(),
        ))
    }

    async fn append_credential(&self, _event: CredentialEvent) -> Result<(), AppError> {
        Err(AppError::Database(
            "Credential audit storage unavailable".into(),
        ))
    }

    async fn append_content(&self, _event: ContentEvent) -> Result<(), AppError> {
        Err(AppError::Database(
            "Content audit storage unavailable".into(),
        ))
    }

    async fn append_publication(&self, _event: PublicationEvent) -> Result<(), AppError> {
        Err(AppError::Internal(
            "Publication audit is unavailable".into(),
        ))
    }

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

    async fn append_feedback(&self, event: FeedbackEvent) -> Result<(), AppError> {
        self.events
            .clone_with_type::<FeedbackEvent>()
            .insert_one(event)
            .await?;
        Ok(())
    }

    async fn append_source(&self, event: SourceEvent) -> Result<(), AppError> {
        self.events
            .clone_with_type::<SourceEvent>()
            .insert_one(event)
            .await?;
        Ok(())
    }

    async fn append_credential(&self, event: CredentialEvent) -> Result<(), AppError> {
        self.events
            .clone_with_type::<CredentialEvent>()
            .insert_one(event)
            .await?;
        Ok(())
    }

    async fn append_content(&self, event: ContentEvent) -> Result<(), AppError> {
        self.events
            .clone_with_type::<ContentEvent>()
            .insert_one(event)
            .await?;
        Ok(())
    }

    async fn append_publication(&self, event: PublicationEvent) -> Result<(), AppError> {
        self.events
            .clone_with_type::<PublicationEvent>()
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
fn action_filter(kind: Option<AuditKind>) -> Result<bson::Document, AppError> {
    use bson::doc;
    use FeedbackAction::*;

    match kind {
        Some(AuditKind::Roles) => Ok(doc! {"action":"users.assign_roles"}),
        Some(AuditKind::UserAccess) => Ok(doc! {"action":"users.manage_access"}),
        Some(AuditKind::Catalog) => Ok(doc! {"action":"access_levels.manage"}),
        Some(AuditKind::Source) => Ok(doc! {"action":"sources.manage"}),
        Some(AuditKind::Credential) => Ok(doc! {"action":"credentials.manage"}),
        Some(AuditKind::Content) => {
            Ok(doc! {"action":{"$in":["documents.edit","documents.archive"]}})
        }
        Some(AuditKind::Publication) => Ok(doc! {"action":"documents.publish_ci"}),
        Some(AuditKind::Feedback) | None => {
            let mut actions = Vec::new();
            if kind.is_none() {
                actions.extend(
                    [
                        "users.assign_roles",
                        "users.manage_access",
                        "access_levels.manage",
                        "sources.manage",
                        "credentials.manage",
                        "documents.edit",
                        "documents.archive",
                        "documents.publish_ci",
                    ]
                    .map(bson::Bson::from),
                );
            }
            for action in [
                Resolve,
                Duplicate,
                CompleteDelivery,
                Claim,
                AddDelivery,
                LinkDelivery,
                CancelDelivery,
                Submit,
                ReopenStale,
                SyncDelivery,
            ] {
                actions.push(
                    bson::serialize_to_bson(&action)
                        .map_err(|e| AppError::Database(e.to_string()))?,
                );
            }
            Ok(doc! {"action":{"$in":actions}})
        }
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
        let mut filter = action_filter(query.kind)?;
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
        // Include a top-level `timestamp <= time` bound so the planner can
        // seek directly into the descending timestamp index instead of
        // scanning from MaxKey or running a blocking sort over `$or`.
        if let Some(cursor) = before {
            let (time, id) = parse_cursor(&cursor)
                .ok_or_else(|| AppError::BadRequest("Invalid audit cursor".into()))?;
            filter.insert("timestamp", doc! {"$lte": time});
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
    fn original_ci_publications_still_decode_and_keep_the_same_wire_format() {
        for operation in ["ingest", "sync"] {
            let row = bson::doc! {
                "timestamp": bson::DateTime::from_millis(42),
                "actor_id": "legacy", "request_id": "r1", "channel": "rest",
                "action": "documents.publish_ci", "outcome": "applied",
                "publication": {
                    "operation": operation, "source_id": "docs", "release": "v1",
                    "job_id": null, "attempt": null,
                    "counts": {
                        "saved": 1, "unchanged": 0, "archived": 0,
                        "pending_upload": 0, "archive_candidates": 0, "indexed": true,
                    },
                },
            };
            let event: AuditRecord = bson::deserialize_from_document(row).unwrap();
            let json = serde_json::to_value(&event).unwrap();
            assert_eq!(json["publication"]["operation"], operation);
            assert_eq!(json["publication"]["counts"]["saved"], 1);
            assert_eq!(json["publication"]["source_id"], "docs");
            serde_json::from_value::<AuditRecord>(json).unwrap();
        }
    }

    #[test]
    fn feedback_actions_round_trip_through_storage_and_typed_history() {
        use FeedbackAction::*;
        let feedback = action_filter(Some(AuditKind::Feedback)).unwrap();
        let all = action_filter(None).unwrap();
        let actions = [
            (Resolve, "feedback.resolve"),
            (Duplicate, "feedback.duplicate"),
            (CompleteDelivery, "feedback.complete_delivery"),
            (Claim, "feedback.claim"),
            (AddDelivery, "feedback.add_delivery"),
            (LinkDelivery, "feedback.link_delivery"),
            (CancelDelivery, "feedback.cancel_delivery"),
            (Submit, "feedback.submit"),
            (ReopenStale, "feedback.reopen_stale"),
            (SyncDelivery, "feedback.sync_delivery"),
        ];
        assert_eq!(
            feedback
                .get_document("action")
                .unwrap()
                .get_array("$in")
                .unwrap()
                .len(),
            actions.len()
        );
        for (action, code) in actions {
            for filter in [&feedback, &all] {
                let allowed = filter
                    .get_document("action")
                    .unwrap()
                    .get_array("$in")
                    .unwrap();
                assert!(allowed.contains(&bson::Bson::from(code)), "{code}");
            }
            let event = FeedbackEvent {
                timestamp: DateTime::from_timestamp_millis(42).unwrap(),
                request_id: "r1".into(),
                actor_id: "manager".into(),
                channel: "mcp".into(),
                outcome: Outcome::Applied,
                action,
                feedback_id: Some("fb-1".into()),
                delivery_id: Some("lkd_a".into()),
                affected: Some(1),
            };
            let mut row = bson::serialize_to_document(&event).unwrap();
            assert_eq!(
                row,
                bson::doc! {
                    "timestamp": bson::DateTime::from_millis(42),
                    "request_id": "r1", "actor_id": "manager", "channel": "mcp",
                    "outcome": "applied", "action": code, "feedback_id": "fb-1", "delivery_id": "lkd_a", "affected": 1_i64,
                }
            );
            row.insert("private_field", "omitted");
            let record: AuditRecord = bson::deserialize_from_document(row).unwrap();
            let json = serde_json::to_value(record).unwrap();
            assert_eq!(json["action"], code);
            assert!(json.get("private_field").is_none());
            let decoded: AuditRecord = serde_json::from_value(json).unwrap();
            assert!(matches!(decoded.details, AuditDetails::Feedback {
                action: saved, feedback_id: Some(id), delivery_id: Some(delivery), affected: Some(1)
            } if saved == action && id == "fb-1" && delivery == "lkd_a"));
        }
    }

    #[test]
    fn feedback_intent_can_omit_id_and_count_but_requires_a_known_action() {
        let event = FeedbackEvent {
            timestamp: Utc::now(),
            request_id: "r2".into(),
            actor_id: "worker".into(),
            channel: "job".into(),
            outcome: Outcome::Requested,
            action: FeedbackAction::ReopenStale,
            delivery_id: None,
            feedback_id: None,
            affected: None,
        };
        let mut row = bson::serialize_to_document(&event).unwrap();
        assert!(!row.contains_key("feedback_id"));
        assert!(!row.contains_key("affected"));
        let record: AuditRecord = bson::deserialize_from_document(row.clone()).unwrap();
        assert_eq!(record.outcome, Outcome::Requested);
        assert!(matches!(
            record.details,
            AuditDetails::Feedback {
                action: FeedbackAction::ReopenStale,
                delivery_id: None,
                feedback_id: None,
                affected: None
            }
        ));
        row.insert("action", "feedback.read");
        assert!(bson::deserialize_from_document::<AuditRecord>(row).is_err());
    }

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
    fn source_events_round_trip_without_raw_fields_and_are_filterable() {
        for (kind, sources_only) in [(Some(AuditKind::Source), true), (None, false)] {
            let filter = action_filter(kind).unwrap();
            if sources_only {
                assert_eq!(filter, bson::doc! {"action": "sources.manage"});
            } else {
                let all = filter
                    .get_document("action")
                    .unwrap()
                    .get_array("$in")
                    .unwrap();
                assert!(all.contains(&bson::Bson::from("sources.manage")));
            }
        }
        for (operation, code, source_id) in [
            (SourceOperation::Save, "save", Some("alpha".to_owned())),
            (SourceOperation::Delete, "delete", None),
        ] {
            let event = SourceEvent {
                timestamp: DateTime::from_timestamp_millis(42).unwrap(),
                request_id: "r1".into(),
                actor_id: "admin".into(),
                channel: Channel::Web,
                action: Permission::SourcesManage,
                operation,
                source_id: source_id.clone(),
                token_id: None,
                outcome: Outcome::Requested,
            };
            let mut row = bson::serialize_to_document(&event).unwrap();
            let mut expected = bson::doc! {
                "timestamp": bson::DateTime::from_millis(42),
                "request_id": "r1", "actor_id": "admin", "channel": "web",
                "action": "sources.manage", "operation": code, "outcome": "requested",
            };
            if let Some(id) = &source_id {
                expected.insert("source_id", id.as_str());
            }
            assert_eq!(row.len(), expected.len());
            for (key, value) in &expected {
                assert_eq!(row.get(key), Some(value), "{key}");
            }
            row.insert("repository_url", "https://example.invalid");
            let record: AuditRecord = bson::deserialize_from_document(row).unwrap();
            let json = serde_json::to_value(&record).unwrap();
            assert_eq!(json["action"], "sources.manage");
            assert!(json.get("repository_url").is_none());
            let decoded: AuditRecord = serde_json::from_value(json).unwrap();
            assert!(matches!(decoded.details, AuditDetails::Source {
                operation: saved, source_id: id, token_id: None
            } if saved == operation && id == source_id));
        }
        let bad = bson::doc! {
            "timestamp": bson::DateTime::now(), "request_id": "r", "actor_id": "a",
            "channel": "web", "outcome": "applied", "action": "sources.manage", "operation": "promote",
        };
        assert!(bson::deserialize_from_document::<AuditRecord>(bad).is_err());
    }

    #[test]
    fn content_events_round_trip_without_titles_or_bodies() {
        assert_eq!(
            action_filter(Some(AuditKind::Content)).unwrap(),
            bson::doc! {"action": {"$in": ["documents.edit", "documents.archive"]}}
        );
        let all = action_filter(None).unwrap();
        let all = all
            .get_document("action")
            .unwrap()
            .get_array("$in")
            .unwrap();
        assert!(all.contains(&bson::Bson::from("documents.edit")));
        assert!(all.contains(&bson::Bson::from("documents.archive")));

        let event = ContentEvent {
            timestamp: DateTime::from_timestamp_millis(42).unwrap(),
            request_id: "r1".into(),
            actor_id: "alice".into(),
            channel: Channel::Web,
            action: Permission::DocumentsEdit,
            operation: Some(ContentOperation::Create),
            slug: Some("guides/setup".into()),
            access_level: Some("internal".into()),
            outcome: Outcome::Applied,
        };
        let mut row = bson::serialize_to_document(&event).unwrap();
        assert_eq!(
            row,
            bson::doc! {
                "timestamp": bson::DateTime::from_millis(42), "request_id": "r1",
                "actor_id": "alice", "channel": "web", "action": "documents.edit",
                "operation": "create", "slug": "guides/setup",
                "access_level": "internal", "outcome": "applied",
            }
        );
        row.insert("title", "Secret plans");
        let record: AuditRecord = bson::deserialize_from_document(row).unwrap();
        let json = serde_json::to_value(&record).unwrap();
        assert!(json.get("title").is_none());
        assert!(matches!(
            serde_json::from_value::<AuditRecord>(json).unwrap().details,
            AuditDetails::Content {
                operation: Some(ContentOperation::Create),
                slug: Some(slug),
                access_level: Some(level),
            } if slug == "guides/setup" && level == "internal"
        ));

        // A refusal before the page is known carries only the action.
        let denied = bson::doc! {
            "timestamp": bson::DateTime::now(), "request_id": "r", "actor_id": "a",
            "channel": "web", "outcome": "denied", "action": "documents.edit",
        };
        let record: AuditRecord = bson::deserialize_from_document(denied).unwrap();
        assert!(matches!(
            record.details,
            AuditDetails::Content {
                operation: None,
                slug: None,
                access_level: None
            }
        ));

        let archived = ContentEvent {
            action: Permission::DocumentsArchive,
            operation: None,
            ..event
        };
        let record: AuditRecord =
            bson::deserialize_from_document(bson::serialize_to_document(&archived).unwrap())
                .unwrap();
        assert!(matches!(
            record.details,
            AuditDetails::Archive {
                slug: Some(slug),
                access_level: Some(level),
            } if slug == "guides/setup" && level == "internal"
        ));
    }

    #[test]
    fn credential_events_round_trip_by_owner_and_drop_unknown_fields() {
        assert_eq!(
            action_filter(Some(AuditKind::Credential)).unwrap(),
            bson::doc! {"action": "credentials.manage"}
        );
        let all = action_filter(None).unwrap();
        let all = all
            .get_document("action")
            .unwrap()
            .get_array("$in")
            .unwrap();
        assert!(all.contains(&bson::Bson::from("credentials.manage")));

        let event = CredentialEvent {
            timestamp: DateTime::from_timestamp_millis(42).unwrap(),
            request_id: "r1".into(),
            actor_id: "alice".into(),
            channel: Channel::Rest,
            action: CredentialAction::Manage,
            operation: CredentialOperation::Deactivate,
            credential_id: Some("t1".into()),
            credential_kind: Some(CredentialKind::Machine),
            target_user_id: None,
            outcome: Outcome::Applied,
        };
        let mut row = bson::serialize_to_document(&event).unwrap();
        assert_eq!(
            row,
            bson::doc! {
                "timestamp": bson::DateTime::from_millis(42), "request_id": "r1",
                "actor_id": "alice", "channel": "rest", "action": "credentials.manage",
                "operation": "deactivate", "credential_id": "t1",
                "credential_kind": "machine", "outcome": "applied",
            }
        );
        row.insert("token_hash", "abc");
        row.insert("target_user_id", "bob");
        let record: AuditRecord = bson::deserialize_from_document(row).unwrap();
        let json = serde_json::to_value(&record).unwrap();
        assert!(json.get("token_hash").is_none());
        assert_eq!(json["target_user_id"], "bob");
        assert!(matches!(
            serde_json::from_value::<AuditRecord>(json).unwrap().details,
            AuditDetails::Credential {
                operation: CredentialOperation::Deactivate,
                credential_kind: Some(CredentialKind::Machine),
                ..
            }
        ));
        let bad = bson::doc! {
            "timestamp": bson::DateTime::now(), "request_id": "r", "actor_id": "a",
            "channel": "web", "outcome": "applied", "action": "credentials.manage", "operation": "rotate",
        };
        assert!(bson::deserialize_from_document::<AuditRecord>(bad).is_err());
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
