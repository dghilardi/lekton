# Google Ranking API reranking

Google reranking is optional and disabled by default. It applies after retrieval
in RAG chat, Learn, MCP `search_documents` and `rag-eval`; `rag-bench` accepts
the same reranker fields in its benchmark TOML.

MCP runs the same retrieval as the chat, hybrid search included, without the
steps that call an LLM (rewriter, analyzer, HyDE): the caller is already an LLM.
Its `limit` (default 5, max 20) replaces `rag.context_chunk_limit`, and its
`expand_to_section` replaces `rag.expand_to_parent`. Each search makes one
reranking request, except with `mode: "lexical"`, which keeps the order of the
search index.

```sh
LKN__RAG__RERANKER_VERTEX_PROJECT_ID=my-project
# Optional; empty uses this Google ranking model:
LKN__RAG__RERANKER_VERTEX_MODEL=semantic-ranker-default@latest
```

These map to `rag.reranker_vertex_project_id` and `rag.reranker_vertex_model` in the
typed application configuration. A nonempty Google project takes precedence over
`reranker_url`, `reranker_api_key`, `reranker_model`, and `reranker_headers`; those
settings are ignored for Google. The dedicated Google model field leaves a pinned
cross-encoder model intact when switching providers. Clearing the
Google project restores the existing Jina/Infinity/Cohere-compatible provider;
with both project and URL empty, reranking remains disabled. Chat and embedding
models and their configuration are independent and unchanged.

## Authentication and project setup

Reuse the same service account / Application Default Credentials supported by
Lekton's Vertex chat and embedding providers (`gcp_auth`), for example an existing
`GOOGLE_APPLICATION_CREDENTIALS` service account file or an attached runtime
service account. No static bearer token or reranker API key is needed. Each call
asks the token provider for a valid token; the library caches and refreshes it.
The requested OAuth scope is `https://www.googleapis.com/auth/cloud-platform`,
which the [rank method accepts](https://docs.cloud.google.com/generative-ai-app-builder/docs/reference/rest/v1/projects.locations.rankingConfigs/rank).

Before opting in, a project administrator must:

- Enable billing and the **Discovery Engine API** (`discoveryengine.googleapis.com`)
  on the configured ranking project. Enabling Vertex AI alone is insufficient.
- Grant the runtime identity `discoveryengine.rankingConfigs.rank` on that
  project's ranking config, through an appropriate role or a custom role. Consult
  the [Discovery Engine roles](https://docs.cloud.google.com/iam/docs/roles-permissions/discoveryengine).
  Existing chat/embedding permissions do not imply ranking permission.
- Ensure the identity can consume services on the configured project
  (`serviceusage.services.use`, for example via Service Usage Consumer). This
  permission is required for every call because Lekton always sends the configured
  project in `x-goog-user-project` for quota/billing. A 403 can indicate this
  permission is missing even when ranking and Vertex chat permissions are present.

The implementation always calls
`https://discoveryengine.googleapis.com/v1/projects/PROJECT/locations/global/rankingConfigs/default_ranking_config:rank`.
It does not inherit a regional Vertex endpoint, enable APIs, or change IAM.
Use a project ID or project number; for legacy domain-scoped IDs such as
`example.com:project`, configure the project number.

## Cost

Google bills each request, up to 100 passages, so every chat question and every
MCP search counts as one. Lekton records them as `reranker` in the AI usage
report and in `lekton_llm_requests_total`. Set the price to include them in the
report's credits, the daily ceiling and the per-user budget:

```toml
[usage.pricing."semantic-ranker-default@latest"]
per_call = 1.0 # with a credit worth a thousandth of a dollar
```

Failed requests are not recorded.

## Limits and fallback

All reranker providers use separate retrieval and final-context budgets:

```sh
LKN__RAG__RETRIEVAL_CANDIDATE_LIMIT=50
LKN__RAG__CONTEXT_CHUNK_LIMIT=10
```

These map to `rag.retrieval_candidate_limit` and `rag.context_chunk_limit`.
Both are positive; the final context limit must not exceed the candidate limit,
and the candidate limit must not exceed **100**. Defaults are 50 candidates and
10 final chunks. The same fields work in `rag-bench` TOML. For CPU-hosted
cross-encoders, lower `LKN__RAG__RETRIEVAL_CANDIDATE_LIMIT` if scoring 50 passages
approaches the 30-second timeout. Query fan-out is deduplicated and capped at
five variants: the standalone original plus at most four analyzer subqueries
(the analyzer asks for two to four).
Each vector query can fetch the candidate limit; the merged unique pool is capped
separately. Invalid budgets are
rejected at startup and in retrieval-only evaluation initialization.

Each vector/subquery search fetches up to the candidate limit when reranking is
active. Results are merged with RRF, deduplicated by vector point (or source/chunk
identity for legacy hits without IDs), and fused with the optional lexical signal
**before** the merged candidate cap. Subquery top hits are reserved within that
pool, subject to the configured cap. The reranker chooses the final context by
relevance; subquery diversity is not forced again after reranking. Provider errors
fall back to the first context-sized slice of the candidate pool. Attachments are
filtered before fusion/reranking when attachment indexing is disabled, and all
search calls retain caller access-level and draft filters.

**Independent hybrid retrieval:** with the analyzer on, Meilisearch is queried
with the one to five keyword searches it returns in the same LLM call, in the
language of the question and in English. A whole question would match pages by
its common words, which are rare terms where most pages are in another language.
Vector retrieval and the reranker keep the full question. Without the analyzer,
when it fails, and for MCP, the pre-HyDE natural-language variants query
Meilisearch too. The original standalone question is always among them,
preserving identifiers/intent that decomposition could omit. The analyzer and
rewriter prompts request verbatim product names, API paths and error identifiers.
HyDE affects embedding inputs only; hypothetical answer text is never a lexical
query or context passage.

When attachments are included, the attachment index is queried too. Up to four
matching pages are added to the documents below, never in their place, and up to
three passages come from each page, through
`VectorStore::search_attachment_chunks` and its access-level filter.

Meilisearch document ranks are fused across query variants. At most eight unique
documents are then resolved through `VectorStore::search_document_chunks`, using
the strongest matching query's embedding (the question's, for a keyword search)
to select at most three relevant passages **anywhere** in each document. With
HyDE enabled that embedding is the hypothetical answer's, so exact identifiers steer document discovery but not
which passages are picked inside a document. This is a scoped relevance search, not a
scroll of the first chunks. Every lookup reapplies Qdrant access-level, draft,
document and attachment filters; a Meilisearch hit alone grants no access.
Discovery and passage lookup each have a 5-second deadline, so the lexical
branch adds at most about 10 seconds to a turn. Failures and timeouts retain the
other retrieval results; an unavailable lexical branch falls back to vector
retrieval.

**Payload indexes:** startup creates one for each field that searches filter by:
`access_levels`, `is_draft`, `document_slug`, `attachment_key`, `tags`,
`source_id` and `source_kind`. It waits for them, and does nothing when they
exist. If one cannot be created on a new collection, RAG stays off, as with any
other error in creating it. On an existing collection Lekton logs an error and
goes on: access levels and drafts are still enforced, but searches are slower.
Filtering by `slug_prefix` needs Qdrant 1.19 or later.

Lexical document rank and within-document passage relevance form one passage
ranking (round-robin first passages across documents before second/third).
That ranking and the merged vector ranking receive equal RRF weight, with stable
chunk-ID deduplication. A top vector hit and a top lexical hit are reserved when
the candidate cap permits; a one-slot budget retains vector priority. Additional
vector-subquery anchors follow. Lexical-only documents can reach the reranker and
final context even with no global vector hits. Existing candidate/context budgets
still apply to the merged pool and final/fallback selection.

**Index tradeoff:** Meilisearch indexes one entry per document: title, slug,
tags, the short preview and the full plain-text body (see
[search indexing](operations.md#full-text-indexing)), so an identifier deep in
a document can discover it. Discovery requests only slugs, with Meilisearch's
`frequency` matching strategy so common question words are dropped before rare
identifiers. Entries indexed before full-body search only match
their metadata and preview until a search re-index. Passage selection inside a
discovered document uses dense semantic relevance, not chunk-level BM25, so no
re-embedding or Qdrant change is needed.

Without a reranker, the pre/post lists stay final-context sized. Vector-only
retrieval requests only that many hits. Hybrid retrieval retains its existing
small vector overfetch (three times the final limit, capped by the candidate
budget), plus the same bounded independent lexical passage lookups. The final
context then starts with the top vector hit and the top lexical passage, followed
by the fused ranking, so lexical passages enter context without reranking. The
earlier document-level boost of vector chunks from lexically matched documents
is replaced by this passage fusion.
Thrifty mode skips analyzer, HyDE, rewriting, lexical search and reranking, and
requests only the final vector count. The existing prompt-character budget and
optional parent-section expansion still apply after chunk selection.

`rag-eval` uses this same pipeline: `pre_rerank` exposes the bounded candidate pool
and `post_rerank` the bounded final context. Choose a comparison `--top-k` no larger
than the final context limit, or raise the context budget for larger-k evaluations.
Both evaluation CLIs warn when `--top-k` exceeds the final context limit.
No live Google quality evaluation is implied by the mock regression tests.

The [ranking guide](https://docs.cloud.google.com/generative-ai-app-builder/docs/ranking)
currently documents up to **1000 records** per request. Lekton rejects larger
candidate sets and uses chat's original retrieval order; it does not split batches
and compare independently ranked scores. Older client references still mention
200 records; deployments subject to that limit also fall back on API rejection.
Google's per-record context window depends on the selected model (512 tokens for
older models, 1024 for version 004 and later); Google handles oversized content
through segmentation and may truncate very long records. Lekton sends the chunk
text and document title without its own token truncation.

Empty candidate lists or `top_n = 0` perform no auth or HTTP work. Otherwise,
`topN` is clamped to the candidate count. Per-request opaque IDs map results back
to the original chunks, preserving source metadata and retrieval scores, as the
URL provider does. The returned scores determine order only; MCP also returns
them as `rerank_score`. Unknown, malformed,
or duplicate IDs, invalid scores, missing records, HTTP/auth failures, and
30-second timeouts all return an error to chat's retrieval-order fallback. A
missing scalar score is treated as zero per protobuf JSON defaults. The timeout
covers token refresh and HTTP response processing. ADC initialization also has a
30-second bound; if it fails at server startup, chat continues without reranking
and logs a warning. Evaluation initialization reports the error instead.

Tests use local mock HTTP servers and a fake `TokenProvider`. They verify token
requests and refreshed token use without credentials. They do not validate live
Google IAM, API enablement, quotas, or retrieval quality for a particular corpus.
