use crate::db::audit_repository::{
    AuditDetails, AuditRepository, Channel, Outcome, Publication, PublicationCounts,
    PublicationEvent, PublicationOperation,
};
use crate::error::AppError;
use chrono::Utc;

pub(crate) struct PublicationAudit<'a> {
    repo: &'a dyn AuditRepository,
    request_id: String,
    actor_id: &'a str,
    publication: Publication,
}

impl<'a> PublicationAudit<'a> {
    pub fn new(
        repo: &'a dyn AuditRepository,
        actor_id: &'a str,
        operation: PublicationOperation,
        source_id: &str,
        release: Option<&str>,
    ) -> Self {
        Self {
            repo,
            request_id: uuid::Uuid::new_v4().to_string(),
            actor_id,
            publication: Publication {
                operation,
                source_id: audit_identifier(source_id),
                release: release.and_then(audit_identifier),
                job_id: None,
                attempt: None,
                counts: None,
            },
        }
    }

    pub fn for_job(mut self, id: &str, attempt: u32) -> Self {
        self.publication.job_id = Some(id.to_owned());
        self.publication.attempt = Some(attempt);
        self
    }

    pub async fn request(&self) -> Result<(), AppError> {
        self.record(Outcome::Requested, None).await
    }

    pub async fn finish(&self, outcome: Outcome, counts: Option<PublicationCounts>) {
        if let Err(error) = self.record(outcome, counts).await {
            tracing::error!(request_id = %self.request_id, ?outcome, %error, "Cannot record publication outcome");
        }
    }

    async fn record(
        &self,
        outcome: Outcome,
        counts: Option<PublicationCounts>,
    ) -> Result<(), AppError> {
        self.repo
            .append_publication(PublicationEvent {
                timestamp: Utc::now(),
                request_id: self.request_id.clone(),
                actor_id: self.actor_id.to_owned(),
                channel: Channel::Rest,
                outcome,
                details: AuditDetails::Publication {
                    publication: Publication {
                        counts,
                        ..self.publication.clone()
                    },
                },
            })
            .await
    }
}

fn audit_identifier(value: &str) -> Option<String> {
    (!value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control))
        .then(|| value.to_owned())
}

impl From<&crate::db::models::IngestResponse> for PublicationCounts {
    fn from(response: &crate::db::models::IngestResponse) -> Self {
        Self {
            saved: usize::from(response.changed),
            unchanged: usize::from(!response.changed),
            indexed: Some(response.indexed),
            ..Self::default()
        }
    }
}
