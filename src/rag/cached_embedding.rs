use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use sha2::{Digest, Sha256};

use crate::db::embedding_cache_repository::{EmbeddingCacheEntry, EmbeddingCacheRepository};
use crate::error::AppError;
use crate::usage::UsageKey;

use super::embedding::{EmbedPurpose, EmbeddingService};

// ── Helpers ───────────────────────────────────────────────────────────────────

/// SHA-256 hex digest of the given string.
fn sha256_hex(text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// Builds the cache namespace that scopes every embedding entry.
///
/// It holds everything that changes the vector of a text: the model name, the
/// vector dimensions, the backend endpoint, the purpose and its prefix. Without
/// one of them, changing it would return stale vectors, with the wrong size for
/// Qdrant or wrong results. Changing any of them naturally busts the cache, so
/// it doubles as a bumpable cache-version namespace.
pub fn cache_namespace(
    model: &str,
    dimensions: u32,
    endpoint: &str,
    purpose: EmbedPurpose,
    prefix: &str,
) -> String {
    let hash = sha256_hex(&format!("{endpoint}\n{prefix}"));
    let purpose = match purpose {
        EmbedPurpose::Document => "document",
        EmbedPurpose::Query => "query",
    };
    format!("{model}|{dimensions}|{}|{purpose}", &hash[..16])
}

/// Every cache namespace this RAG configuration writes and reads: the one of
/// the documents, then the one of the queries.
///
/// The cache wraps exactly one embedding backend: the configured
/// `embedding_model` behind `embedding_url` or a Vertex project, used for
/// chunks and, with `embedding_cache_query`, for chat queries too. The
/// reranker is a cross-encoder that does not embed, and the evaluation tools
/// bypass the cache, so neither adds a namespace. Startup builds the cache
/// from this, and the admin purge refuses to delete what it returns.
pub fn configured_cache_namespaces(rag: &crate::config::RagConfig) -> [String; 2] {
    // Endpoint identity: distinct per backend so repointing the URL (or Vertex
    // project) busts the cache instead of returning stale vectors from the old
    // backend.
    let endpoint = if rag.embedding_vertex_project_id.is_empty() {
        format!("oai:{}", rag.embedding_url)
    } else {
        format!(
            "vertex:{}/{}",
            rag.embedding_vertex_project_id, rag.embedding_vertex_location
        )
    };
    [
        (EmbedPurpose::Document, &rag.embedding_document_prefix),
        (EmbedPurpose::Query, &rag.embedding_query_prefix),
    ]
    .map(|(purpose, prefix)| {
        cache_namespace(
            &rag.embedding_model,
            rag.embedding_dimensions,
            &endpoint,
            purpose,
            prefix,
        )
    })
}

// ── CachedEmbeddingService ────────────────────────────────────────────────────

/// Wraps any [`EmbeddingService`] with a MongoDB-backed cache.
///
/// Before calling the inner service the cache is consulted for all requested
/// texts in a single batch query; only the missing vectors are forwarded to
/// the inner service, then persisted for future reuse.
pub struct CachedEmbeddingService {
    inner: Arc<dyn EmbeddingService>,
    cache: Arc<dyn EmbeddingCacheRepository>,
    /// Namespaces of the documents and of the queries, part of the cache key.
    /// Build them with [`configured_cache_namespaces`].
    namespaces: [String; 2],
    /// Whether to persist the original text alongside the embedding.
    store_text: bool,
}

impl CachedEmbeddingService {
    pub fn new(
        inner: Arc<dyn EmbeddingService>,
        cache: Arc<dyn EmbeddingCacheRepository>,
        namespaces: [String; 2],
        store_text: bool,
    ) -> Self {
        Self {
            inner,
            cache,
            namespaces,
            store_text,
        }
    }
}

#[async_trait]
impl EmbeddingService for CachedEmbeddingService {
    /// The spend ceiling is checked by the inner service, not here: a cache hit
    /// costs nothing, so an exhausted ceiling must not refuse one.
    async fn embed(
        &self,
        key: &UsageKey,
        purpose: EmbedPurpose,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, AppError> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let [document, query] = &self.namespaces;
        let namespace = match purpose {
            EmbedPurpose::Document => document,
            EmbedPurpose::Query => query,
        };

        // 1. Hash every input text as it is: indentation and line breaks mean
        //    something in code and tables.
        let hashes: Vec<String> = texts.iter().map(|t| sha256_hex(t)).collect();

        // 2. Batch-fetch whatever is already in the cache.
        let pairs: Vec<(String, String)> = hashes
            .iter()
            .map(|h| (h.clone(), namespace.clone()))
            .collect();
        let cached_entries = self.cache.get_many(&pairs).await?;

        let mut cache_map: HashMap<String, Vec<f32>> = cached_entries
            .into_iter()
            .map(|e| (e.hash, e.embedding))
            .collect();

        // 3. Identify which inputs are still missing from the cache, once per
        //    distinct text: a batch may repeat a text, and each copy needs the
        //    same vector, not a second paid embedding.
        let mut seen = std::collections::HashSet::new();
        let missing_indices: Vec<usize> = hashes
            .iter()
            .enumerate()
            .filter(|(_, h)| !cache_map.contains_key(*h) && seen.insert(*h))
            .map(|(i, _)| i)
            .collect();

        if !missing_indices.is_empty() {
            // 4. Embed only the missing texts.
            let missing_texts: Vec<String> =
                missing_indices.iter().map(|&i| texts[i].clone()).collect();
            let new_vectors = self.inner.embed(key, purpose, &missing_texts).await?;

            // 5. Persist the newly generated embeddings (skip empty vectors —
            //    some backends return [] for degenerate inputs).
            let entries_to_store: Vec<EmbeddingCacheEntry> = missing_indices
                .iter()
                .zip(new_vectors.iter())
                .filter(|(_, v)| !v.is_empty())
                .map(|(&i, v)| EmbeddingCacheEntry {
                    hash: hashes[i].clone(),
                    model: namespace.clone(),
                    embedding: v.clone(),
                    generated_at: Utc::now(),
                    text: if self.store_text {
                        Some(texts[i].clone())
                    } else {
                        None
                    },
                })
                .collect();

            if !entries_to_store.is_empty() {
                if let Err(e) = self.cache.upsert_many(entries_to_store).await {
                    // Cache write failures are non-fatal: log and continue.
                    tracing::warn!("embedding cache write failed (non-fatal): {e}");
                }
            }

            // 6. Merge new vectors into the local map.
            for (&i, v) in missing_indices.iter().zip(new_vectors) {
                cache_map.insert(hashes[i].clone(), v);
            }
        }

        // 7. Reconstruct the result slice in the original input order. Cloned,
        //    not taken: a repeated text needs its vector more than once.
        let result: Vec<Vec<f32>> = hashes
            .iter()
            .map(|h| cache_map.get(h).cloned().unwrap_or_default())
            .collect();

        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // ── Helpers ──────────────────────────────────────────────────────────────

    struct CountingEmbedding {
        call_count: Mutex<usize>,
        /// The texts sent to the backend.
        embedded: Mutex<Vec<String>>,
        keys: Mutex<Vec<UsageKey>>,
        dims: usize,
    }

    impl CountingEmbedding {
        fn new(dims: usize) -> Self {
            Self {
                call_count: Mutex::new(0),
                embedded: Mutex::new(Vec::new()),
                keys: Mutex::new(Vec::new()),
                dims,
            }
        }
        fn calls(&self) -> usize {
            *self.call_count.lock().unwrap()
        }
        fn keys(&self) -> Vec<UsageKey> {
            self.keys.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl EmbeddingService for CountingEmbedding {
        async fn embed(
            &self,
            key: &UsageKey,
            _: EmbedPurpose,
            texts: &[String],
        ) -> Result<Vec<Vec<f32>>, AppError> {
            *self.call_count.lock().unwrap() += 1;
            self.embedded.lock().unwrap().extend_from_slice(texts);
            self.keys.lock().unwrap().push(key.clone());
            Ok(texts.iter().map(|_| vec![0.1f32; self.dims]).collect())
        }
    }

    struct InMemoryCache {
        store: Mutex<HashMap<(String, String), EmbeddingCacheEntry>>,
    }

    impl InMemoryCache {
        fn new() -> Self {
            Self {
                store: Mutex::new(HashMap::new()),
            }
        }
    }

    #[async_trait]
    impl EmbeddingCacheRepository for InMemoryCache {
        async fn get_many(
            &self,
            queries: &[(String, String)],
        ) -> Result<Vec<EmbeddingCacheEntry>, AppError> {
            let store = self.store.lock().unwrap();
            Ok(queries
                .iter()
                .filter_map(|q| store.get(q).cloned())
                .collect())
        }

        async fn upsert_many(&self, entries: Vec<EmbeddingCacheEntry>) -> Result<(), AppError> {
            let mut store = self.store.lock().unwrap();
            for e in entries {
                store.insert((e.hash.clone(), e.model.clone()), e);
            }
            Ok(())
        }

        async fn namespace_stats(
            &self,
        ) -> Result<Vec<crate::db::embedding_cache_repository::NamespaceStats>, AppError> {
            unimplemented!("not used by these tests")
        }

        async fn delete_namespaces(&self, _: &[String]) -> Result<u64, AppError> {
            unimplemented!("not used by these tests")
        }
    }

    fn make_service(
        dims: usize,
    ) -> (
        Arc<CountingEmbedding>,
        Arc<InMemoryCache>,
        CachedEmbeddingService,
    ) {
        let inner = Arc::new(CountingEmbedding::new(dims));
        let cache = Arc::new(InMemoryCache::new());
        let svc = CachedEmbeddingService::new(
            inner.clone(),
            cache.clone(),
            ["test-model".to_string(), "test-queries".to_string()],
            false,
        );
        (inner, cache, svc)
    }

    // ── Tests ─────────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn empty_input_returns_empty() {
        let (_, _, svc) = make_service(4);
        let result = svc
            .embed(&UsageKey::System, EmbedPurpose::Document, &[])
            .await
            .unwrap();
        assert!(result.is_empty());
    }

    #[tokio::test]
    async fn duplicate_texts_in_one_batch_all_get_their_vector() {
        // Two chunks with the same text (a repeated boilerplate paragraph, two
        // identical table rows) must both be indexed, whether the text was
        // cached already or not.
        let (inner, _, svc) = make_service(4);
        let texts = vec![
            "same text".to_string(),
            "other".to_string(),
            "same text".to_string(),
        ];

        let first = svc
            .embed(&UsageKey::System, EmbedPurpose::Document, &texts)
            .await
            .unwrap();
        assert!(
            first.iter().all(|v| v.len() == 4),
            "uncached duplicates: {first:?}"
        );
        assert_eq!(
            inner.embedded.lock().unwrap().len(),
            2,
            "each distinct text embedded once"
        );

        let cached = svc
            .embed(&UsageKey::System, EmbedPurpose::Document, &texts)
            .await
            .unwrap();
        assert!(
            cached.iter().all(|v| v.len() == 4),
            "cached duplicates: {cached:?}"
        );
    }

    #[tokio::test]
    async fn first_call_goes_to_inner() {
        let (inner, _, svc) = make_service(4);
        let texts = vec!["hello world".to_string()];
        let result = svc
            .embed(&UsageKey::System, EmbedPurpose::Document, &texts)
            .await
            .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].len(), 4);
        assert_eq!(inner.calls(), 1);
    }

    #[tokio::test]
    async fn the_caller_is_forwarded_to_the_inner_service_unchanged() {
        // The cache sits between every embedding caller and the accounting, so
        // a hardcoded key here would misattribute the entire embedding spend —
        // silently, since the vectors would still be correct.
        let (inner, _, svc) = make_service(4);
        let caller = UsageKey::User("u-42".into());

        svc.embed(&caller, EmbedPurpose::Query, &["a query".to_string()])
            .await
            .unwrap();

        assert_eq!(inner.keys(), vec![caller]);
    }

    #[tokio::test]
    async fn second_call_hits_cache() {
        let (inner, _, svc) = make_service(4);
        let texts = vec!["hello world".to_string()];
        svc.embed(&UsageKey::System, EmbedPurpose::Document, &texts)
            .await
            .unwrap();
        svc.embed(&UsageKey::System, EmbedPurpose::Document, &texts)
            .await
            .unwrap();
        // Inner service should only have been called once
        assert_eq!(inner.calls(), 1);
    }

    #[tokio::test]
    async fn texts_that_differ_only_in_whitespace_are_embedded_as_they_are() {
        // Not the same YAML: they must not share a vector.
        let texts = ["a:\n  b: 1".to_string(), "a:\nb: 1".to_string()];
        let (inner, _, svc) = make_service(4);
        svc.embed(&UsageKey::System, EmbedPurpose::Document, &texts)
            .await
            .unwrap();
        assert_eq!(*inner.embedded.lock().unwrap(), texts);
    }

    #[tokio::test]
    async fn a_document_and_a_query_with_the_same_text_do_not_share_a_vector() {
        let (inner, _, svc) = make_service(4);
        let texts = ["hello world".to_string()];
        for purpose in [EmbedPurpose::Document, EmbedPurpose::Query] {
            for _ in 0..2 {
                svc.embed(&UsageKey::System, purpose, &texts).await.unwrap();
            }
        }
        assert_eq!(inner.calls(), 2);
    }

    #[tokio::test]
    async fn batch_partial_cache_hit() {
        let (inner, _, svc) = make_service(4);
        // Warm up cache with first text
        svc.embed(
            &UsageKey::System,
            EmbedPurpose::Document,
            &["text one".to_string()],
        )
        .await
        .unwrap();
        assert_eq!(inner.calls(), 1);

        // Second call: "text one" (cached) + "text two" (missing)
        let result = svc
            .embed(
                &UsageKey::System,
                EmbedPurpose::Document,
                &["text one".to_string(), "text two".to_string()],
            )
            .await
            .unwrap();
        assert_eq!(result.len(), 2);
        // Inner was called again, but only for 1 text
        assert_eq!(inner.calls(), 2);
    }

    #[tokio::test]
    async fn different_namespace_misses_cache() {
        // Same text + same backing cache, but two services scoped to different
        // namespaces (e.g. different dimensions or endpoint) must not share entries.
        let namespaces = |dimensions| {
            [EmbedPurpose::Document, EmbedPurpose::Query]
                .map(|purpose| cache_namespace("m", dimensions, "oai:http://a", purpose, ""))
        };
        let inner = Arc::new(CountingEmbedding::new(4));
        let cache = Arc::new(InMemoryCache::new());
        let svc_a =
            CachedEmbeddingService::new(inner.clone(), cache.clone(), namespaces(768), false);
        let svc_b =
            CachedEmbeddingService::new(inner.clone(), cache.clone(), namespaces(1024), false);
        let texts = vec!["hello world".to_string()];
        svc_a
            .embed(&UsageKey::System, EmbedPurpose::Document, &texts)
            .await
            .unwrap();
        svc_b
            .embed(&UsageKey::System, EmbedPurpose::Document, &texts)
            .await
            .unwrap();
        // Distinct namespaces → both went to the inner service.
        assert_eq!(inner.calls(), 2);
    }

    #[test]
    fn cache_namespace_varies_with_each_component() {
        use EmbedPurpose::{Document, Query};
        let host = "oai:http://host";
        let base = || cache_namespace("model-x", 768, host, Document, "doc: ");
        for other in [
            cache_namespace("model-y", 768, host, Document, "doc: "),
            cache_namespace("model-x", 1024, host, Document, "doc: "),
            cache_namespace("model-x", 768, "oai:http://other", Document, "doc: "),
            cache_namespace("model-x", 768, host, Query, "doc: "),
            cache_namespace("model-x", 768, host, Document, ""),
        ] {
            assert_ne!(base(), other);
        }
        // Stable for identical inputs.
        assert_eq!(base(), base());
    }

    #[tokio::test]
    async fn store_text_flag_persists_text() {
        let inner = Arc::new(CountingEmbedding::new(4));
        let cache = Arc::new(InMemoryCache::new());
        let svc = CachedEmbeddingService::new(
            inner.clone(),
            cache.clone(),
            ["test-model".to_string(), "test-queries".to_string()],
            true, // store_text = true
        );
        svc.embed(
            &UsageKey::System,
            EmbedPurpose::Document,
            &["store me".to_string()],
        )
        .await
        .unwrap();

        let _entries = cache
            .get_many(&[("*".to_string(), "*".to_string())])
            .await
            .unwrap();
        // get_many with wildcard returns nothing — retrieve by actual hash
        let hash = sha256_hex("store me");
        let entries = cache
            .get_many(&[(hash, "test-model".to_string())])
            .await
            .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text.as_deref(), Some("store me"));
    }
}
