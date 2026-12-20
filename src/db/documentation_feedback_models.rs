use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::AppError;

/// Commit trailer key that carries a delivery id (ADR-0001).
pub const DELIVERY_TRAILER: &str = "Lekton-Delivery";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentationFeedbackKind {
    MissingInfo,
    Improvement,
}

impl DocumentationFeedbackKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MissingInfo => "missing_info",
            Self::Improvement => "improvement",
        }
    }
}

impl std::str::FromStr for DocumentationFeedbackKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim() {
            "missing_info" => Ok(Self::MissingInfo),
            "improvement" => Ok(Self::Improvement),
            other => Err(format!(
                "Unsupported feedback kind '{other}'. Expected 'missing_info' or 'improvement'"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentationFeedbackStatus {
    Open,
    /// Taken in charge by `claimed_by`, who plans its deliveries. Excluded from
    /// the open queue so it is not re-worked.
    InProgress,
    /// Every delivery is planned; resolved once all of them are completed.
    InReview,
    Resolved,
}

impl DocumentationFeedbackStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::InReview => "in_review",
            Self::Resolved => "resolved",
        }
    }
}

impl std::str::FromStr for DocumentationFeedbackStatus {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim() {
            "open" => Ok(Self::Open),
            "in_progress" => Ok(Self::InProgress),
            "in_review" => Ok(Self::InReview),
            "resolved" => Ok(Self::Resolved),
            other => Err(format!(
                "Unsupported feedback status '{other}'. Expected 'open', 'in_progress', 'in_review', or 'resolved'"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Pending,
    Completed,
    Cancelled,
}

impl DeliveryStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// One planned change in one repository, normally one pull request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedbackDelivery {
    /// `lkd_` + 32 hex characters, carried by the [`DELIVERY_TRAILER`] commit trailer.
    pub id: String,
    /// Source the change lands in. Recorded, not enforced at completion.
    pub source_id: String,
    pub status: DeliveryStatus,
    #[serde(default)]
    pub pull_request_url: Option<String>,
    pub created_by: String,
    #[serde(with = "crate::db::bson_datetime")]
    pub created_at: DateTime<Utc>,
    /// Set when the delivery is completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion: Option<DeliveryCompletion>,
}

/// Where a source's last sync stopped, as `lekton-sync`'s history provider
/// names it, e.g. `{"type": "git-commit", "value": "<sha>"}`. Opaque to the
/// server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReference {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: String,
}

/// Who completed a delivery, and from which sync.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeliveryCompletion {
    /// Service token name for a sync, user id when completed by hand.
    pub completed_by: String,
    /// Source the completing sync came from.
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default)]
    pub reference: Option<SyncReference>,
    #[serde(with = "crate::db::bson_datetime")]
    pub completed_at: DateTime<Utc>,
    /// Why a delivery was completed by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentationFeedback {
    pub id: String,
    pub kind: DocumentationFeedbackKind,
    pub status: DocumentationFeedbackStatus,
    pub title: String,
    pub summary: String,
    #[serde(default)]
    pub related_resources: Vec<String>,
    #[serde(default)]
    pub search_queries: Vec<String>,
    pub created_by: String,
    #[serde(with = "crate::db::bson_datetime")]
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub duplicate_of: Option<String>,
    #[serde(default)]
    pub resolution_note: Option<String>,
    #[serde(default)]
    pub related_feedback_ids: Vec<String>,
    #[serde(default)]
    pub user_goal: Option<String>,
    #[serde(default)]
    pub missing_information: Option<String>,
    #[serde(default)]
    pub impact: Option<String>,
    #[serde(default)]
    pub suggested_target_resource: Option<String>,
    #[serde(default)]
    pub target_resource_uri: Option<String>,
    #[serde(default)]
    pub problem_summary: Option<String>,
    #[serde(default)]
    pub proposal: Option<String>,
    #[serde(default)]
    pub supporting_resources: Vec<String>,
    #[serde(default)]
    pub expected_benefit: Option<String>,
    /// Bumped on every change; delivery workflow writes only apply to the
    /// revision they read.
    #[serde(default)]
    pub revision: i64,
    // ── Claim / deliveries (ADR-0001) ─────────────────────────────────────────
    /// User id of the claimant, set while `in_progress` or `in_review`.
    #[serde(default)]
    pub claimed_by: Option<String>,
    /// When the item was taken in charge.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::db::auth_models::option_bson_datetime"
    )]
    pub claimed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub deliveries: Vec<FeedbackDelivery>,
}

impl DocumentationFeedback {
    /// Take an open item in charge. Claiming again as the same claimant is a
    /// no-op, so an agent can retry.
    pub fn claim(&mut self, user_id: &str, now: DateTime<Utc>) -> Result<(), AppError> {
        match self.status {
            DocumentationFeedbackStatus::Open => {
                self.status = DocumentationFeedbackStatus::InProgress;
                self.claimed_by = Some(user_id.to_string());
                self.claimed_at = Some(now);
                Ok(())
            }
            DocumentationFeedbackStatus::InProgress
                if self.claimed_by.as_deref() == Some(user_id) =>
            {
                Ok(())
            }
            status => Err(AppError::BadRequest(format!(
                "Documentation feedback '{}' is {} and cannot be claimed",
                self.id,
                status.as_str()
            ))),
        }
    }

    pub fn add_delivery(
        &mut self,
        user_id: &str,
        delivery: FeedbackDelivery,
    ) -> Result<(), AppError> {
        self.require_claimant(user_id)?;
        self.deliveries.push(delivery);
        Ok(())
    }

    pub fn attach_pull_request(
        &mut self,
        user_id: &str,
        delivery_id: &str,
        url: &str,
    ) -> Result<(), AppError> {
        self.require_claimant(user_id)?;
        self.pending_delivery(delivery_id)?.pull_request_url = Some(url.to_string());
        Ok(())
    }

    /// Cancel a pending delivery, e.g. a declined pull request. The claimant
    /// or an administrator may cancel.
    pub fn cancel_delivery(
        &mut self,
        user_id: &str,
        is_admin: bool,
        delivery_id: &str,
    ) -> Result<(), AppError> {
        if is_admin {
            self.require_active()?;
        } else {
            self.require_claimant(user_id)?;
        }
        self.pending_delivery(delivery_id)?.status = DeliveryStatus::Cancelled;
        self.settle();
        Ok(())
    }

    /// Complete a pending delivery. The item must be active (`in_progress` or
    /// `in_review`) and is resolved when it is in review and no other delivery
    /// is left pending.
    pub fn complete_delivery(
        &mut self,
        delivery_id: &str,
        completion: DeliveryCompletion,
    ) -> Result<(), AppError> {
        self.require_active()?;
        let delivery = self.pending_delivery(delivery_id)?;
        delivery.status = DeliveryStatus::Completed;
        delivery.completion = Some(completion);
        self.settle();
        Ok(())
    }

    /// Declare every delivery planned. Needs at least one that is not cancelled.
    pub fn submit_for_review(&mut self, user_id: &str) -> Result<(), AppError> {
        self.require_claimant(user_id)?;
        if self.status != DocumentationFeedbackStatus::InProgress {
            return Err(AppError::BadRequest(format!(
                "Documentation feedback '{}' is already in review",
                self.id
            )));
        }
        if self
            .deliveries
            .iter()
            .all(|d| d.status == DeliveryStatus::Cancelled)
        {
            return Err(AppError::BadRequest(
                "Create a delivery before submitting for review".into(),
            ));
        }
        self.status = DocumentationFeedbackStatus::InReview;
        self.settle();
        Ok(())
    }

    /// An item in review is resolved when every remaining delivery is
    /// completed, and goes back to `in_progress` (or `open` if it has no
    /// claimant, e.g. migrated legacy claims) when none remains.
    fn settle(&mut self) {
        if self.status != DocumentationFeedbackStatus::InReview {
            return;
        }
        let mut active = self
            .deliveries
            .iter()
            .filter(|d| d.status != DeliveryStatus::Cancelled)
            .peekable();
        if active.peek().is_none() {
            self.status = if self.claimed_by.is_some() {
                DocumentationFeedbackStatus::InProgress
            } else {
                DocumentationFeedbackStatus::Open
            };
        } else if active.all(|d| d.status == DeliveryStatus::Completed) {
            self.status = DocumentationFeedbackStatus::Resolved;
        }
    }

    fn require_active(&self) -> Result<(), AppError> {
        match self.status {
            DocumentationFeedbackStatus::InProgress | DocumentationFeedbackStatus::InReview => {
                Ok(())
            }
            status => Err(AppError::BadRequest(format!(
                "Documentation feedback '{}' is {}",
                self.id,
                status.as_str()
            ))),
        }
    }

    fn require_claimant(&self, user_id: &str) -> Result<(), AppError> {
        self.require_active()?;
        if self.claimed_by.as_deref() == Some(user_id) {
            Ok(())
        } else {
            Err(AppError::Forbidden(format!(
                "Documentation feedback '{}' is claimed by someone else",
                self.id
            )))
        }
    }

    fn pending_delivery(&mut self, delivery_id: &str) -> Result<&mut FeedbackDelivery, AppError> {
        let delivery = self
            .deliveries
            .iter_mut()
            .find(|d| d.id == delivery_id)
            .ok_or_else(|| AppError::NotFound(format!("Delivery '{delivery_id}' not found")))?;
        if delivery.status != DeliveryStatus::Pending {
            return Err(AppError::BadRequest(format!(
                "Delivery '{delivery_id}' is {}",
                delivery.status.as_str()
            )));
        }
        Ok(delivery)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_from_str_accepts_supported_values() {
        assert_eq!(
            "missing_info".parse::<DocumentationFeedbackKind>().unwrap(),
            DocumentationFeedbackKind::MissingInfo
        );
        assert_eq!(
            "improvement".parse::<DocumentationFeedbackKind>().unwrap(),
            DocumentationFeedbackKind::Improvement
        );
    }

    #[test]
    fn status_from_str_accepts_supported_values() {
        assert_eq!(
            "open".parse::<DocumentationFeedbackStatus>().unwrap(),
            DocumentationFeedbackStatus::Open
        );
        assert_eq!(
            "in_progress"
                .parse::<DocumentationFeedbackStatus>()
                .unwrap(),
            DocumentationFeedbackStatus::InProgress
        );
        assert_eq!(
            "resolved".parse::<DocumentationFeedbackStatus>().unwrap(),
            DocumentationFeedbackStatus::Resolved
        );
        assert_eq!(
            DocumentationFeedbackStatus::InProgress.as_str(),
            "in_progress"
        );
        assert_eq!(
            "in_review".parse::<DocumentationFeedbackStatus>().unwrap(),
            DocumentationFeedbackStatus::InReview
        );
    }

    fn item() -> DocumentationFeedback {
        DocumentationFeedback {
            id: "df_1".into(),
            kind: DocumentationFeedbackKind::MissingInfo,
            status: DocumentationFeedbackStatus::Open,
            title: "t".into(),
            summary: "s".into(),
            related_resources: vec![],
            search_queries: vec![],
            created_by: "reporter".into(),
            created_at: Utc::now(),
            duplicate_of: None,
            resolution_note: None,
            related_feedback_ids: vec![],
            user_goal: None,
            missing_information: None,
            impact: None,
            suggested_target_resource: None,
            target_resource_uri: None,
            problem_summary: None,
            proposal: None,
            supporting_resources: vec![],
            expected_benefit: None,
            revision: 0,
            claimed_by: None,
            claimed_at: None,
            deliveries: vec![],
        }
    }

    fn delivery(id: &str) -> FeedbackDelivery {
        FeedbackDelivery {
            id: id.into(),
            source_id: "docs".into(),
            status: DeliveryStatus::Pending,
            pull_request_url: None,
            created_by: "agent".into(),
            created_at: Utc::now(),
            completion: None,
        }
    }

    fn claimed() -> DocumentationFeedback {
        let mut item = item();
        item.claim("agent", Utc::now()).unwrap();
        item
    }

    #[test]
    fn claim_is_exclusive_and_idempotent_for_the_claimant() {
        let mut item = claimed();
        assert_eq!(item.status, DocumentationFeedbackStatus::InProgress);
        item.claim("agent", Utc::now()).unwrap();
        assert!(item.claim("other", Utc::now()).is_err());
        item.add_delivery("agent", delivery("lkd_a")).unwrap();
        item.submit_for_review("agent").unwrap();
        assert!(item.claim("agent", Utc::now()).is_err());
    }

    #[test]
    fn only_the_claimant_changes_deliveries() {
        let mut item = claimed();
        assert!(item.add_delivery("other", delivery("lkd_a")).is_err());
        assert!(item.add_delivery("agent", delivery("lkd_a")).is_ok());
        assert!(item
            .attach_pull_request("other", "lkd_a", "https://x/pr/1")
            .is_err());
        assert!(item.cancel_delivery("other", false, "lkd_a").is_err());
        assert!(item.submit_for_review("other").is_err());
        item.attach_pull_request("agent", "lkd_a", "https://x/pr/1")
            .unwrap();
        assert_eq!(
            item.deliveries[0].pull_request_url.as_deref(),
            Some("https://x/pr/1")
        );
    }

    #[test]
    fn an_open_item_has_no_claimant_to_act() {
        let mut item = item();
        assert!(item.add_delivery("agent", delivery("lkd_a")).is_err());
        assert!(item.cancel_delivery("admin", true, "lkd_a").is_err());
    }

    #[test]
    fn submit_needs_a_delivery_that_is_not_cancelled() {
        let mut item = claimed();
        assert!(item.submit_for_review("agent").is_err());
        item.add_delivery("agent", delivery("lkd_a")).unwrap();
        item.cancel_delivery("agent", false, "lkd_a").unwrap();
        assert!(item.submit_for_review("agent").is_err());
        item.add_delivery("agent", delivery("lkd_b")).unwrap();
        item.submit_for_review("agent").unwrap();
        assert_eq!(item.status, DocumentationFeedbackStatus::InReview);
        assert!(item.submit_for_review("agent").is_err());
    }

    #[test]
    fn submitting_with_every_delivery_completed_resolves() {
        let mut item = claimed();
        let mut done = delivery("lkd_a");
        done.status = DeliveryStatus::Completed;
        item.add_delivery("agent", done).unwrap();
        item.add_delivery("agent", delivery("lkd_b")).unwrap();
        item.cancel_delivery("agent", false, "lkd_b").unwrap();
        item.submit_for_review("agent").unwrap();
        assert_eq!(item.status, DocumentationFeedbackStatus::Resolved);
    }

    #[test]
    fn cancelling_settles_an_item_in_review() {
        let mut item = claimed();
        let mut done = delivery("lkd_a");
        done.status = DeliveryStatus::Completed;
        item.add_delivery("agent", done).unwrap();
        item.add_delivery("agent", delivery("lkd_b")).unwrap();
        item.submit_for_review("agent").unwrap();
        assert_eq!(item.status, DocumentationFeedbackStatus::InReview);
        assert!(item.cancel_delivery("agent", false, "lkd_a").is_err());
        item.cancel_delivery("admin", true, "lkd_b").unwrap();
        assert_eq!(item.status, DocumentationFeedbackStatus::Resolved);

        let mut item = claimed();
        item.add_delivery("agent", delivery("lkd_c")).unwrap();
        item.submit_for_review("agent").unwrap();
        item.cancel_delivery("agent", false, "lkd_c").unwrap();
        assert_eq!(item.status, DocumentationFeedbackStatus::InProgress);
        assert_eq!(item.claimed_by.as_deref(), Some("agent"));
    }

    fn completion() -> DeliveryCompletion {
        DeliveryCompletion {
            completed_by: "ci-token".into(),
            source_id: Some("docs".into()),
            reference: None,
            completed_at: Utc::now(),
            note: None,
        }
    }

    #[test]
    fn completing_records_it_and_resolves_only_in_review() {
        let mut item = claimed();
        item.add_delivery("agent", delivery("lkd_a")).unwrap();
        item.add_delivery("agent", delivery("lkd_b")).unwrap();
        item.complete_delivery("lkd_a", completion()).unwrap();
        assert_eq!(item.status, DocumentationFeedbackStatus::InProgress);
        assert_eq!(
            item.deliveries[0].completion.as_ref().unwrap().completed_by,
            "ci-token"
        );
        assert!(item.complete_delivery("lkd_a", completion()).is_err());
        assert!(item.complete_delivery("lkd_x", completion()).is_err());

        item.submit_for_review("agent").unwrap();
        assert_eq!(item.status, DocumentationFeedbackStatus::InReview);
        item.complete_delivery("lkd_b", completion()).unwrap();
        assert_eq!(item.status, DocumentationFeedbackStatus::Resolved);
    }

    #[test]
    fn resolved_item_rejects_pending_delivery_completion_and_migrated_cancel_reopens() {
        let mut resolved = claimed();
        resolved.add_delivery("agent", delivery("lkd_a")).unwrap();
        resolved.status = DocumentationFeedbackStatus::Resolved;
        assert!(resolved.complete_delivery("lkd_a", completion()).is_err());

        // A migrated claim has status InReview and claimed_by: None.
        let mut migrated = item();
        migrated.status = DocumentationFeedbackStatus::InReview;
        migrated.deliveries.push(delivery("lkd_m"));
        migrated.cancel_delivery("admin", true, "lkd_m").unwrap();
        assert_eq!(migrated.status, DocumentationFeedbackStatus::Open);

        let mut migrated_done = item();
        migrated_done.status = DocumentationFeedbackStatus::InReview;
        migrated_done.deliveries.push(delivery("lkd_m2"));
        migrated_done
            .complete_delivery("lkd_m2", completion())
            .unwrap();
        assert_eq!(migrated_done.status, DocumentationFeedbackStatus::Resolved);
    }
}
