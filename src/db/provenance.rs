use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ProvenanceSource {
    Git { revision: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceChange {
    pub revision: String,
    pub author: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineSpan {
    /// One-based, inclusive start in the imported Markdown body.
    pub from: u32,
    /// Exclusive end.
    pub to: u32,
    pub change: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribution {
    pub source: ProvenanceSource,
    pub authors: Vec<String>,
    pub changes: Vec<SourceChange>,
    pub spans: Vec<LineSpan>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ProvenanceUpdate {
    Replace { attribution: Attribution },
    Clear,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ProvenanceCheck {
    Replace { digest: String },
    Clear,
}

/// A source path is stable across changes to the page's public slug.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProvenanceKey {
    pub source_id: String,
    pub source_path: String,
    pub release: Option<String>,
}

#[cfg(feature = "ssr")]
impl ProvenanceKey {
    pub(crate) fn for_document(doc: &super::models::Document) -> Option<Self> {
        Some(Self {
            source_id: doc.source_id.clone()?,
            source_path: doc.source_path.clone()?,
            release: doc.release.clone(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvenanceFingerprint {
    pub content_hash: String,
    pub digest: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentProvenance {
    #[serde(flatten)]
    pub key: ProvenanceKey,
    #[serde(flatten)]
    pub fingerprint: ProvenanceFingerprint,
    pub attribution: Attribution,
}

#[cfg(feature = "ssr")]
impl Attribution {
    pub(crate) fn validate(&self, markdown: &str) -> Result<(), crate::error::AppError> {
        use crate::error::AppError;

        // Leave headroom for BSON and for the rest of the durable queue record.
        if self.spans.len() > 20_000
            || self.changes.len() > self.spans.len()
            || self.authors.len() > self.changes.len()
        {
            return Err(AppError::BadRequest(
                "Attribution exceeds its size limit".into(),
            ));
        }
        let ProvenanceSource::Git { revision } = &self.source;
        if !is_git_revision(revision)
            || self.authors.iter().any(|name| {
                name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control)
            })
            || self.changes.iter().any(|change| {
                change.author as usize >= self.authors.len()
                    || change.revision.len() != revision.len()
                    || !is_git_revision(&change.revision)
            })
        {
            return Err(AppError::BadRequest(
                "Invalid attribution author or revision".into(),
            ));
        }

        let limit = markdown.lines().count() + 1;
        let mut previous_end = 1;
        for span in &self.spans {
            if span.from < previous_end
                || span.to <= span.from
                || span.to as usize > limit
                || span.change as usize >= self.changes.len()
            {
                return Err(AppError::BadRequest(
                    "Invalid attribution line interval".into(),
                ));
            }
            previous_end = span.to;
        }
        Ok(())
    }

    pub(crate) fn digest(&self) -> Result<String, crate::error::AppError> {
        // The analyzed snapshot may advance without affecting any line.
        let payload = serde_json::to_string(&("git", &self.authors, &self.changes, &self.spans))?;
        Ok(crate::auth::token_service::TokenService::hash_token(
            &payload,
        ))
    }
}

#[cfg(feature = "ssr")]
pub(crate) fn is_git_revision(revision: &str) -> bool {
    matches!(revision.len(), 40 | 64) && revision.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    #[test]
    fn checks_intervals_against_the_imported_body() {
        let mut map = Attribution {
            source: ProvenanceSource::Git {
                revision: "a".repeat(40),
            },
            authors: vec!["Elena Rossi".into()],
            changes: vec![SourceChange {
                revision: "b".repeat(40),
                author: 0,
            }],
            spans: vec![LineSpan {
                from: 1,
                to: 3,
                change: 0,
            }],
        };
        assert!(map.validate("first\r\nsecond").is_ok());
        assert!(map.validate("first\n").is_err());
        let digest = map.digest().unwrap();
        map.source = ProvenanceSource::Git {
            revision: "c".repeat(40),
        };
        assert_eq!(map.digest().unwrap(), digest);
        map.spans.push(LineSpan {
            from: 2,
            to: 3,
            change: 0,
        });
        assert!(map.validate("first\nsecond").is_err());
    }
}
