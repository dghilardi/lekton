use crate::db::audit_repository::{
    audit_identifier, AuditDetails, AuditRepository, Channel, Outcome, Publication,
    PublicationCounts, PublicationEvent, PublicationOperation,
};
use crate::error::AppError;
use chrono::Utc;

pub(crate) struct PublicationAudit<'a> {
    repo: &'a dyn AuditRepository,
    request_id: String,
    actor_id: String,
    publication: Publication,
}

impl<'a> PublicationAudit<'a> {
    pub fn new(
        repo: &'a dyn AuditRepository,
        actor_id: &str,
        operation: PublicationOperation,
        source_id: &str,
        release: Option<&str>,
    ) -> Self {
        Self::with_target(
            repo,
            actor_id,
            operation,
            audit_identifier(source_id),
            release.and_then(audit_identifier),
        )
    }

    pub fn schema(
        repo: &'a dyn AuditRepository,
        actor_id: &str,
        name: &str,
        version: &str,
    ) -> Self {
        Self::with_target(
            repo,
            actor_id,
            PublicationOperation::IngestSchema {
                name: audit_identifier(name),
                version: audit_identifier(version),
            },
            None,
            None,
        )
    }

    pub fn prompt(repo: &'a dyn AuditRepository, actor_id: &str, slug: &str) -> Self {
        Self::with_target(
            repo,
            actor_id,
            PublicationOperation::IngestPrompt {
                slug: audit_identifier(slug),
            },
            None,
            None,
        )
    }

    /// A sync of schemas or prompts, which have no source.
    pub fn sync(
        repo: &'a dyn AuditRepository,
        actor_id: &str,
        operation: PublicationOperation,
    ) -> Self {
        Self::with_target(repo, actor_id, operation, None, None)
    }

    fn with_target(
        repo: &'a dyn AuditRepository,
        actor_id: &str,
        operation: PublicationOperation,
        source_id: Option<String>,
        release: Option<String>,
    ) -> Self {
        Self {
            repo,
            request_id: uuid::Uuid::new_v4().to_string(),
            actor_id: actor_id.to_owned(),
            publication: Publication {
                operation,
                source_id,
                release,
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

    /// Record a refusal even when a precondition fails before the write.
    pub async fn begin(&self, precondition: Result<(), AppError>) -> Result<(), AppError> {
        if let Err(error) = precondition {
            self.finish(error_outcome(&error), None).await;
            return Err(error);
        }
        self.request().await
    }

    pub async fn complete<T>(
        &self,
        result: Result<T, AppError>,
        counts: impl FnOnce(&T) -> Option<PublicationCounts>,
    ) -> Result<T, AppError> {
        match &result {
            Ok(response) => self.finish(Outcome::Applied, counts(response)).await,
            Err(error) => self.finish(error_outcome(error), None).await,
        }
        result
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

fn error_outcome(error: &AppError) -> Outcome {
    match error {
        AppError::Auth(_) | AppError::Forbidden(_) => Outcome::Denied,
        AppError::BadRequest(_) => Outcome::Rejected,
        _ => Outcome::Unknown,
    }
}

/// Keeps an event readable, and far from MongoDB's size limit.
const MAX_ARCHIVED_NAMES: usize = 100;

impl PublicationCounts {
    pub fn archive(&mut self, name: &str) {
        self.archived += 1;
        if self.archived_names.len() < MAX_ARCHIVED_NAMES {
            self.archived_names.extend(audit_identifier(name));
        }
    }

    pub fn ingested(changed: bool) -> Self {
        Self {
            saved: usize::from(changed),
            unchanged: usize::from(!changed),
            ..Self::default()
        }
    }
}

impl From<&crate::db::models::IngestResponse> for PublicationCounts {
    fn from(response: &crate::db::models::IngestResponse) -> Self {
        Self {
            indexed: Some(response.indexed),
            ..Self::ingested(response.changed)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::db::audit_repository::{
        AccessEvent, AuditEvent, AuditFilter, AuditPage, AuditRecord,
    };
    use async_trait::async_trait;

    pub struct AcceptAudit;

    #[async_trait]
    impl AuditRepository for AcceptAudit {
        async fn append(&self, _: AuditEvent) -> Result<(), AppError> {
            unreachable!()
        }
        async fn append_access(&self, _: AccessEvent) -> Result<(), AppError> {
            unreachable!()
        }
        async fn append_publication(&self, _: PublicationEvent) -> Result<(), AppError> {
            Ok(())
        }
        async fn history(
            &self,
            _: AuditFilter,
            _: Option<String>,
        ) -> Result<AuditPage<AuditRecord>, AppError> {
            unreachable!()
        }
        async fn role_history(
            &self,
            _: Option<String>,
            _: Option<String>,
            _: Option<String>,
            _: Option<String>,
        ) -> Result<AuditPage, AppError> {
            unreachable!()
        }
    }

    #[test]
    fn archived_names_are_bounded_and_the_total_is_not() {
        let mut counts = PublicationCounts::default();
        counts.archive("bad\nname");
        for i in 0..150 {
            counts.archive(&format!("docs/{i}"));
        }
        assert_eq!(counts.archived, 151);
        assert_eq!(counts.archived_names.len(), MAX_ARCHIVED_NAMES);
        assert_eq!(counts.archived_names[0], "docs/0");
    }

    #[test]
    fn caller_identifiers_are_bounded_independently() {
        let long = "x".repeat(257);
        let schema = PublicationAudit::schema(&AcceptAudit, "legacy", &long, "v1");
        assert_eq!(
            schema.publication.operation,
            PublicationOperation::IngestSchema {
                name: None,
                version: Some("v1".into()),
            }
        );
        let schema = PublicationAudit::schema(&AcceptAudit, "legacy", "api", "bad\nversion");
        assert_eq!(
            schema.publication.operation,
            PublicationOperation::IngestSchema {
                name: Some("api".into()),
                version: None,
            }
        );
        for slug in ["", "a\tb", &long] {
            let prompt = PublicationAudit::prompt(&AcceptAudit, "legacy", slug);
            assert_eq!(
                prompt.publication.operation,
                PublicationOperation::IngestPrompt { slug: None }
            );
        }
        let release = PublicationAudit::new(
            &AcceptAudit,
            "legacy",
            PublicationOperation::FinalizeRelease,
            "bad\rsource",
            Some(&long),
        );
        assert_eq!(
            (release.publication.source_id, release.publication.release),
            (None, None)
        );
    }
}
