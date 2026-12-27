//! Registry of per-source documentation releases and the movable `latest` alias.
//!
//! A source becomes *release-managed* the first time it is synced with an
//! explicit release. From then on its documents are partitioned by `release`,
//! and exactly one release carries the `latest` alias that unpinned readers
//! resolve to.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::error::AppError;

/// One document expected to exist before a staged release can be finalized.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseDocumentExpectation {
    pub slug: String,
    pub source_path: String,
    pub content_hash: String,
    pub metadata_hash: Option<String>,
}

/// One staged or finalized release of a source's documentation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceRelease {
    /// Matches `Document.source_id`.
    pub source_id: String,
    /// The release tag as passed to `lekton-sync --version` (e.g. `"1.2.0"`).
    pub release: String,
    /// When this release was first synced.
    #[serde(with = "crate::db::bson_datetime")]
    pub first_synced_at: DateTime<Utc>,
    /// When this release was last re-synced.
    #[serde(with = "crate::db::bson_datetime")]
    pub last_synced_at: DateTime<Utc>,
    /// Snapshot declared by the sync that staged this release.
    #[serde(default)]
    pub expected_documents: Vec<ReleaseDocumentExpectation>,
    /// Set only after every expected document has been persisted with matching
    /// hashes. Unfinalized releases are not selectable or promotable.
    #[serde(default, with = "crate::db::bson_datetime::optional")]
    pub finalized_at: Option<DateTime<Utc>>,
}

/// Persistence for the release catalogue and the `latest` alias.
#[async_trait]
pub trait ReleaseRepository: Send + Sync {
    /// Stage a release and its complete expected document snapshot.
    ///
    /// Restaging a tag replaces its expectation. It does *not* un-finalize one
    /// that was already published: the release stays selectable, serving the
    /// content it currently holds, while the new sync is in flight. Dropping it
    /// from the catalogue for the duration would take the release out of the
    /// selector and invalidate the pins of everyone reading it, which is a worse
    /// failure than briefly serving the previous content.
    async fn stage(
        &self,
        source_id: &str,
        release: &str,
        expected_documents: &[ReleaseDocumentExpectation],
    ) -> Result<(), AppError>;

    /// Return one release, whether staged or finalized.
    ///
    /// Distinct from [`Self::list_by_source`], which shows only finalized ones:
    /// finalization itself has to read back the release it is about to publish.
    async fn find(&self, source_id: &str, release: &str)
        -> Result<Option<SourceRelease>, AppError>;

    /// Mark a staged release complete after its expected snapshot is verified.
    async fn finalize(&self, source_id: &str, release: &str) -> Result<(), AppError>;

    /// Stage and immediately finalize a release with no expected documents.
    ///
    /// A convenience for callers that have nothing to verify — tests, and any
    /// path that records a release already known to be complete.
    async fn register(&self, source_id: &str, release: &str) -> Result<(), AppError> {
        self.stage(source_id, release, &[]).await?;
        self.finalize(source_id, release).await
    }

    /// Releases of a source, most recently first *published* first.
    ///
    /// Only finalized ones: a release whose documents never fully landed is not
    /// something a reader may select or an operator may promote.
    ///
    /// Ordered by `first_synced_at` rather than by parsing the tag: release
    /// strings are free-form (`1.2.0`, `2024-06`, `v3-rc1`), so publication
    /// order is the only ordering that is always meaningful.
    async fn list_by_source(&self, source_id: &str) -> Result<Vec<SourceRelease>, AppError>;

    /// Whether the source has published a release — i.e. whether a sync of it
    /// must carry an explicit one.
    ///
    /// Judged on finalized releases only, matching [`Self::list_by_source`]. A
    /// staged release that never completed must not lock the source out of the
    /// unversioned path it is still publishing on, or a single failed first
    /// publish would leave it demanding `--version` with no release to name.
    async fn is_release_managed(&self, source_id: &str) -> Result<bool, AppError>;

    /// The release currently aliased `latest`, if the alias has been set.
    async fn latest(&self, source_id: &str) -> Result<Option<String>, AppError>;

    /// Point `latest` at `release`.
    ///
    /// A single-document upsert, so the alias is never briefly absent or
    /// duplicated — which is why it lives here and not as a boolean spread over
    /// the catalogue rows.
    async fn set_latest(&self, source_id: &str, release: &str) -> Result<(), AppError> {
        self.set_latest_with_pending(source_id, release, &[]).await
    }

    /// Point `latest` at `release` and durably enqueue the slugs whose search
    /// and RAG state must be reconciled.
    async fn set_latest_with_pending(
        &self,
        source_id: &str,
        release: &str,
        pending_slugs: &[String],
    ) -> Result<(), AppError>;

    /// Slugs still awaiting search/RAG reconciliation for this source.
    async fn pending_reindex(&self, source_id: &str) -> Result<Vec<String>, AppError>;

    /// Sources with slugs still awaiting search/RAG reconciliation.
    async fn sources_pending_reindex(&self) -> Result<Vec<String>, AppError>;

    /// Acknowledge one successfully reconciled slug.
    async fn clear_reindex_pending(&self, source_id: &str, slug: &str) -> Result<(), AppError>;
}

/// Deserialization view over a `source_release_aliases` row.
///
/// Only the field we read: `source_id` comes from the query filter, and writes
/// go through a raw update document, so there is nothing else to model.
#[cfg(feature = "ssr")]
#[derive(Deserialize)]
struct ReleaseAlias {
    latest_release: String,
    #[serde(default)]
    reindex_pending: Vec<String>,
}

#[cfg(feature = "ssr")]
pub struct MongoReleaseRepository {
    releases: mongodb::Collection<SourceRelease>,
    aliases: mongodb::Collection<ReleaseAlias>,
}

#[cfg(feature = "ssr")]
impl MongoReleaseRepository {
    pub fn new(db: &mongodb::Database) -> Self {
        Self {
            releases: db.collection("source_releases"),
            aliases: db.collection("source_release_aliases"),
        }
    }
}

#[cfg(feature = "ssr")]
#[async_trait]
impl ReleaseRepository for MongoReleaseRepository {
    async fn stage(
        &self,
        source_id: &str,
        release: &str,
        expected_documents: &[ReleaseDocumentExpectation],
    ) -> Result<(), AppError> {
        use mongodb::bson::{doc, DateTime};
        use mongodb::options::UpdateOptions;

        let now = DateTime::from_millis(Utc::now().timestamp_millis());
        let expected_documents = mongodb::bson::serialize_to_bson(expected_documents)
            .map_err(|e| AppError::Database(format!("serialize release manifest: {e}")))?;
        let update = doc! {
            "$set": {
                "last_synced_at": now,
                "expected_documents": expected_documents,
            },
            // `finalized_at` is seeded null on first sight and never reset:
            // restaging a published release must not de-list it mid-sync. See
            // the trait method's documentation.
            "$setOnInsert": {
                "source_id": source_id,
                "release": release,
                "first_synced_at": now,
                "finalized_at": mongodb::bson::Bson::Null,
            },
        };

        self.releases
            .update_one(doc! { "source_id": source_id, "release": release }, update)
            .with_options(UpdateOptions::builder().upsert(true).build())
            .await
            .map_err(|e| AppError::Database(format!("stage source release: {e}")))?;
        Ok(())
    }

    async fn find(
        &self,
        source_id: &str,
        release: &str,
    ) -> Result<Option<SourceRelease>, AppError> {
        use mongodb::bson::doc;

        self.releases
            .find_one(doc! { "source_id": source_id, "release": release })
            .await
            .map_err(|e| AppError::Database(format!("find source release: {e}")))
    }

    async fn finalize(&self, source_id: &str, release: &str) -> Result<(), AppError> {
        use mongodb::bson::{doc, DateTime};

        let now = DateTime::from_millis(Utc::now().timestamp_millis());
        let result = self
            .releases
            .update_one(
                doc! { "source_id": source_id, "release": release },
                doc! { "$set": { "finalized_at": now, "last_synced_at": now } },
            )
            .await
            .map_err(|e| AppError::Database(format!("finalize source release: {e}")))?;
        if result.matched_count == 0 {
            return Err(AppError::NotFound(format!(
                "staged release '{release}' for source '{source_id}'"
            )));
        }
        Ok(())
    }

    async fn list_by_source(&self, source_id: &str) -> Result<Vec<SourceRelease>, AppError> {
        use futures::TryStreamExt;
        use mongodb::bson::doc;

        self.releases
            .find(doc! {
                "source_id": source_id,
                "finalized_at": { "$type": "date" },
            })
            .sort(doc! { "first_synced_at": -1 })
            .await
            .map_err(|e| AppError::Database(format!("list source releases: {e}")))?
            .try_collect()
            .await
            .map_err(|e| AppError::Database(format!("collect source releases: {e}")))
    }

    async fn is_release_managed(&self, source_id: &str) -> Result<bool, AppError> {
        use mongodb::bson::doc;

        let count = self
            .releases
            .count_documents(doc! {
                "source_id": source_id,
                "finalized_at": { "$type": "date" },
            })
            .await
            .map_err(|e| AppError::Database(format!("count source releases: {e}")))?;
        Ok(count > 0)
    }

    async fn latest(&self, source_id: &str) -> Result<Option<String>, AppError> {
        use mongodb::bson::doc;

        Ok(self
            .aliases
            .find_one(doc! { "source_id": source_id })
            .await
            .map_err(|e| AppError::Database(format!("find latest alias: {e}")))?
            .map(|a| a.latest_release))
    }

    async fn set_latest_with_pending(
        &self,
        source_id: &str,
        release: &str,
        pending_slugs: &[String],
    ) -> Result<(), AppError> {
        use mongodb::bson::doc;
        use mongodb::options::UpdateOptions;

        self.aliases
            .update_one(
                doc! { "source_id": source_id },
                doc! {
                    "$set": { "latest_release": release },
                    "$addToSet": { "reindex_pending": { "$each": pending_slugs } },
                },
            )
            .with_options(UpdateOptions::builder().upsert(true).build())
            .await
            .map_err(|e| AppError::Database(format!("set latest alias: {e}")))?;
        Ok(())
    }

    async fn pending_reindex(&self, source_id: &str) -> Result<Vec<String>, AppError> {
        use mongodb::bson::doc;

        Ok(self
            .aliases
            .find_one(doc! { "source_id": source_id })
            .await
            .map_err(|e| AppError::Database(format!("find promotion reindex backlog: {e}")))?
            .map(|alias| alias.reindex_pending)
            .unwrap_or_default())
    }

    async fn sources_pending_reindex(&self) -> Result<Vec<String>, AppError> {
        use mongodb::bson::doc;

        Ok(self
            .aliases
            .distinct(
                "source_id",
                doc! { "reindex_pending.0": { "$exists": true } },
            )
            .await
            .map_err(|e| AppError::Database(format!("list promotion reindex backlogs: {e}")))?
            .into_iter()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect())
    }

    async fn clear_reindex_pending(&self, source_id: &str, slug: &str) -> Result<(), AppError> {
        use mongodb::bson::doc;

        self.aliases
            .update_one(
                doc! { "source_id": source_id },
                doc! { "$pull": { "reindex_pending": slug } },
            )
            .await
            .map_err(|e| AppError::Database(format!("clear promotion reindex backlog: {e}")))?;
        Ok(())
    }
}

#[cfg(all(test, feature = "ssr"))]
mod tests {
    use super::*;

    #[test]
    fn legacy_alias_deserializes_with_an_empty_reindex_backlog() {
        let alias: ReleaseAlias =
            bson::deserialize_from_document(bson::doc! { "latest_release": "1.0.0" }).unwrap();

        assert_eq!(alias.latest_release, "1.0.0");
        assert!(alias.reindex_pending.is_empty());
    }
}
