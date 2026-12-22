//! A source change has a durable intent before its write. Record only the
//! source ID and the ID of a bound token: never field values, repository URLs,
//! contacts or token names.
use crate::auth::authorization::Permission;
use crate::db::audit_repository::{
    AuditRepository, Channel, Outcome, SourceEvent, SourceOperation,
};
use crate::error::AppError;
use chrono::Utc;

#[derive(Clone)]
pub(crate) struct SourceAudit<'a> {
    repo: &'a dyn AuditRepository,
    event: SourceEvent,
}

impl<'a> SourceAudit<'a> {
    pub fn new(repo: &'a dyn AuditRepository, actor: &str, operation: SourceOperation) -> Self {
        Self {
            repo,
            event: SourceEvent {
                timestamp: Utc::now(),
                request_id: uuid::Uuid::new_v4().to_string(),
                actor_id: actor.to_owned(),
                channel: Channel::Web,
                action: Permission::SourcesManage,
                operation,
                source_id: None,
                token_id: None,
                outcome: Outcome::Requested,
            },
        }
    }

    pub fn target(&mut self, id: &str) {
        self.event.source_id = Some(id.to_owned());
    }

    pub fn token(&mut self, id: &str) {
        self.event.token_id = Some(id.to_owned());
    }

    pub fn channel(mut self, channel: Channel) -> Self {
        self.event.channel = channel;
        self
    }

    pub async fn request(&self) -> Result<(), AppError> {
        let mut event = self.event.clone();
        event.timestamp = Utc::now();
        self.repo.append_source(event).await
    }

    pub async fn finish(&self, outcome: Outcome) {
        let event = SourceEvent {
            timestamp: Utc::now(),
            outcome,
            ..self.event.clone()
        };
        // Failure here must not cause callers to replay a committed operation.
        if let Err(error) = self.repo.append_source(event).await {
            tracing::error!(request_id=%self.event.request_id, ?outcome, %error, "Cannot record source outcome");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::audit_repository::{
        AccessEvent, AuditEvent, AuditFilter, AuditPage, AuditRecord,
    };
    use async_trait::async_trait;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Recorder {
        events: Mutex<Vec<SourceEvent>>,
        fail: bool,
    }

    #[async_trait]
    impl AuditRepository for Recorder {
        async fn append(&self, _: AuditEvent) -> Result<(), AppError> {
            unreachable!()
        }
        async fn append_access(&self, _: AccessEvent) -> Result<(), AppError> {
            unreachable!()
        }
        async fn append_source(&self, event: SourceEvent) -> Result<(), AppError> {
            if self.fail {
                return Err(AppError::Database("down".into()));
            }
            self.events.lock().unwrap().push(event);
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

    #[tokio::test]
    async fn intent_and_outcome_share_request_and_target() {
        let repo = Recorder::default();
        let mut audit = SourceAudit::new(&repo, "admin", SourceOperation::Delete);
        audit.target("alpha");
        audit.request().await.unwrap();
        audit.finish(Outcome::Applied).await;
        let events = repo.events.lock().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].request_id, events[1].request_id);
        assert_eq!(
            [events[0].outcome, events[1].outcome],
            [Outcome::Requested, Outcome::Applied]
        );
        for event in events.iter() {
            assert_eq!(event.actor_id, "admin");
            assert_eq!(event.source_id.as_deref(), Some("alpha"));
            assert_eq!(event.operation, SourceOperation::Delete);
            assert_eq!(event.action, Permission::SourcesManage);
            assert!(matches!(event.channel, Channel::Web));
        }
    }

    #[tokio::test]
    async fn intent_failure_is_returned_but_outcome_failure_is_swallowed() {
        let repo = Recorder {
            fail: true,
            ..Default::default()
        };
        let audit = SourceAudit::new(&repo, "admin", SourceOperation::Save);
        assert!(audit.request().await.is_err());
        audit.finish(Outcome::Unknown).await;
    }
}
