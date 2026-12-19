//! An authenticated feedback operation has a durable intent before its write.
//! Only pass IDs read from storage. In particular, never persist a tool's
//! arguments, a completion note, a token or a user-supplied URL.
use crate::db::audit_repository::{AuditRepository, FeedbackAction, FeedbackEvent, Outcome};
use crate::error::AppError;
use chrono::Utc;

#[derive(Clone)]
pub(crate) struct FeedbackAudit<'a> {
    repo: &'a dyn AuditRepository,
    event: FeedbackEvent,
}

impl<'a> FeedbackAudit<'a> {
    pub fn new(
        repo: &'a dyn AuditRepository,
        actor: &str,
        channel: &'static str,
        action: FeedbackAction,
    ) -> Self {
        Self {
            repo,
            event: FeedbackEvent {
                timestamp: Utc::now(),
                request_id: uuid::Uuid::new_v4().to_string(),
                actor_id: actor.to_owned(),
                channel: channel.into(),
                action,
                feedback_id: None,
                delivery_id: None,
                affected: None,
                outcome: Outcome::Requested,
            },
        }
    }

    pub fn target(&mut self, feedback_id: &str) {
        self.event.feedback_id = Some(feedback_id.to_owned());
    }

    pub fn delivery(&mut self, id: &str) {
        self.event.delivery_id = Some(id.to_owned());
    }

    pub async fn request(&self) -> Result<(), AppError> {
        let mut event = self.event.clone();
        event.timestamp = Utc::now();
        self.repo.append_feedback(event).await
    }

    pub async fn finish(&self, outcome: Outcome, affected: Option<u64>) {
        let event = FeedbackEvent {
            timestamp: Utc::now(),
            outcome,
            affected,
            ..self.event.clone()
        };
        // Failure here must not cause callers to replay a committed operation.
        if let Err(error) = self.repo.append_feedback(event).await {
            tracing::error!(request_id=%self.event.request_id, ?outcome, %error, "Cannot record feedback outcome");
        }
    }
}
