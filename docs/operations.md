# Operations Guide

Runtime procedures for backup, recovery, token rotation, and dependency auditing.

---

## Release Build Pipeline

`Build Binaries` warms Rust dependency caches on `main` when manifests, the lockfile,
toolchain, npm dependencies or its workflow change. Source-only pushes skip this
matrix. Tags and PRs restore main's caches without saving ref-specific copies:
a cache written on one release tag cannot be restored by a later tag. After a
cache eviction, run `Build Binaries` manually on `main` to warm it again.

The publish workflow uses the Linux server and static CLI binaries plus the site
artifact from the same run to assemble the three `linux/amd64` Docker images.
It does not recompile Rust inside Docker. Each image has a separate cache scope.
Server binaries use the same component-erasure compiler flag as cargo-leptos,
matching the site's `always-erase-components` setting.
Integration and E2E tests, platform builds, packaging and release-image smoke tests
must succeed before images are pushed. The smoke tests start the server against MongoDB,
check SSR and static assets, and run both CLI images (including the CI shell).

Release builds run `LEPTOS_HASH_FILES=true cargo leptos build --release`, then
`scripts/stage-site-assets.sh`, which completes `target/site` and writes the `.br`
and `.gz` copies of `pkg/` and `js/` that the server sends to browsers accepting
them. `target/site/hash.txt` lists the hashes in the `pkg/` file names: keep it in the
site root, where the server reads it at startup. After replacing a file in `js/`,
delete its `.br` and `.gz` copies or the server keeps sending the old content.
`custom.css` and the other files in the site root are not compressed, so they can be
replaced freely. To check a running release:

```bash
node scripts/check-served-assets.mjs http://localhost:3000
```

The default Docker builds and the existing `runtime` / `ci` targets still compile
from source. To check the artifact-based targets locally, download the `site`,
`bin-x86_64-unknown-linux-gnu` and `bin-x86_64-unknown-linux-musl` artifacts from
one run into matching subdirectories of `artifacts/`, then run:

```bash
bash scripts/smoke-release-images.sh artifacts
```

## Vertex AI Chat Endpoints

Set `rag.llm.vertex_location` (or the per-step override) to the location supported
by the selected model. Single regions such as `europe-west1` use
`europe-west1-aiplatform.googleapis.com`; `global` uses `aiplatform.googleapis.com`,
and the `eu`/`us` multi-regions use `aiplatform.eu.rep.googleapis.com` and
`aiplatform.us.rep.googleapis.com`. All use the OpenAI-compatible
`/v1beta1/projects/PROJECT/locations/LOCATION/endpoints/openapi` path with the
existing service account/ADC authentication and automatic token refresh.

The endpoint correction requires an image newer than the original `0.41.0`.
For Gemini 3.5 Flash-Lite in EU, use `google/gemini-3.5-flash-lite` and `eu`.
Embedding location/model and the global Google Ranking API remain independent.

## Reverse Proxy And Rate Limiting

Lekton rate-limits dynamic routes, not static fallback assets. By default the limiter uses the peer IP, but it can read `X-Forwarded-For`, `X-Real-IP`, and `Forwarded` only when the direct peer matches `LKN__SERVER__RATE_LIMIT_TRUSTED_PROXIES`.

For nginx on the same host, the default trusted proxies (`127.0.0.1/32,::1/128`) are enough. For container or load-balancer networks, set the proxy IP or CIDR explicitly:

```bash
LKN__SERVER__RATE_LIMIT_TRUSTED_PROXIES="10.0.0.0/8,172.16.0.0/12"
LKN__SERVER__RATE_LIMIT_PER_SECOND=5
LKN__SERVER__RATE_LIMIT_BURST=50
```

Recommended nginx forwarding headers:

```nginx
proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
proxy_set_header X-Real-IP $remote_addr;
proxy_set_header X-Forwarded-Proto $scheme;
proxy_set_header Host $host;
```

`rate_limit_per_second` is the replenish interval in seconds, not a rate: with the values above an IP may send a burst of 50 requests, then one more every 5 seconds. `llm_rate_limit_per_second` works the same way for the LLM endpoints, per user.

If multiple real users share the same public NAT IP, they still share the same IP quota; for that deployment profile raise `rate_limit_burst` and **lower** `rate_limit_per_second` (e.g. `1` for one request per second).

### Streaming responses (chat)

Chat answers stream as Server-Sent Events. Lekton sends `X-Accel-Buffering: no`, so nginx forwards them as they are produced even with `proxy_buffering on`, and a keep-alive comment every 15 seconds, so a slow first token does not trip `proxy_read_timeout`. Other proxies need buffering turned off for `/api/v1/rag/chat` and a read timeout above 15 seconds.

An answer whose stream ends before the model finished — a proxy or the LLM gateway closing the connection — is saved as `interrupted` (or `error` when the stream failed), shown with a warning and a **Regenerate** button, and left out of the context of the next question. When the browser disconnects, the server still finishes and saves the answer.

---

## Durable Document Imports

Document imports are queued in MongoDB (`ingest_jobs`), with content staged in
S3 under `ingest-staging/` in the application's existing bucket. Migration 020
creates the job indexes and the singleton worker lease. Every server replica
starts a candidate worker; the renewable MongoDB lease serializes processing
across replicas. There is no local staging directory or shared-filesystem
requirement.

Configuration, loaded through `AppConfig` (environment overrides use
`LKN__INGEST__<FIELD>`):

```toml
[ingest]
wait_seconds = 20        # HTTP wait, 0..20 seconds; leave proxy headroom
poll_interval_ms = 250  # Database/worker polling, 1..1000 ms
lease_seconds = 60      # Worker lease, 10..3600 seconds; renewed every third
max_attempts = 3        # Total processing attempts, including crash recovery
job_timeout_seconds = 1800 # Execution deadline for one processing attempt
retention_days = 7      # Terminal job status retention, 1..365 days
staging_prefix = "ingest-staging"
```

`POST /api/v1/ingest` keeps its existing JSON payload. Success within the wait
returns `200` and the existing ingest result. Otherwise it returns `202` only
when the client sends `Lekton-Long-Polling: true`; without the header it returns
`409` with `code: "ingest_pending"`. Both contain `job_id`, `state`,
`status_url`, and a `Location` header. Neither response cancels the durable job.
A failed job returns `422` with `code: "ingest_failed"` and an error message.
An indexing failure is a failed job even if its document was saved.

Poll with `POST /api/v1/ingest/jobs/{job_id}/poll` and JSON
`{"service_token":"<service token>"}`. Each poll waits up to `wait_seconds`
and returns `202` while queued/processing, `200` with `state: "succeeded"` and
`result`, or `422` with `state: "failed"` and `error`. Tokens are revalidated
on every poll and must have write access to the document's slug scope. Tokens
are never written into job records, staging objects, or polling URLs. The job
retains the authorized submitter's name for revision audit records.

Identical requests share a job while active. Different updates are queued in
acceptance order; distinct sources also share this queue. A process restart or
lost lease leaves an active job recoverable at the head of the queue. Delivery
is **at least once**: a reclaimed attempt may repeat completed storage/index
operations. Lease loss cancels local work, but an external service may already
have accepted an in-flight operation. Lease deadlines use MongoDB server time rather than replica clocks. The existing document pipeline is not a cross-service
transaction: S3, search and MongoDB may temporarily differ while a job runs.

Terminal status is retained for seven days by default, then MongoDB TTL cleanup
removes it. Successful and failed jobs remove their staged content after durable
completion. A crash after upload but before enqueue/completion cleanup can leave
an orphaned staging object: configure an S3 lifecycle rule on the dedicated
prefix with a retention window longer than the maximum expected queue backlog
and recovery period. Do not expire active jobs' content prematurely.

An archiving sync (unless dry-run), finalization or promotion is rejected while its source has
pending imports. New CLI versions wait for terminal outcomes before advancing.
Use `job_id` in server logs to inspect processing attempts and failures; do not
manually mark a job or document as indexed to clear an error.

---

## Prometheus Metrics

Usage metrics are exposed at `GET /metrics` when the `metrics` feature is enabled (off by default):

```bash
LKN__FEATURES__METRICS=true
# Optional bearer token; when set, scrapers must send Authorization: Bearer <token>.
LKN__SERVER__METRICS_TOKEN="<random-secret>"
```

The endpoint is **not** meant to be public. Protect it at the proxy layer (block `/metrics` on the public vhost, expose it only to the scraper's network) and/or set `metrics_token`.

Exposed series (labels kept low-cardinality — matched route templates, no per-document ids):

- `http_requests_total{method,path,status}` and `http_request_duration_seconds{...}` — HTTP traffic and latency histogram.
- `lekton_search_queries_total`, `lekton_search_zero_results_total` — search volume and content gaps.
- `lekton_document_views_total{kind}` — document reads (`kind` = `markdown`/`upload`/`sync`).
- `lekton_schema_views_total` — schema detail views.
- `lekton_rag_chat_messages_total` — RAG chat usage.
- `lekton_editor_saves_total`, `lekton_document_uploads_total` — content production.
- `lekton_mcp_tool_calls_total{tool,outcome}`, `lekton_mcp_tool_duration_seconds{tool}`, `lekton_mcp_tool_response_bytes{tool}` — MCP tool usage, errors, latency and response size (about 4 bytes per LLM token). Names a client sends that match no tool are grouped as `tool="unknown"`.
- `lekton_mcp_resource_reads_total`, `lekton_mcp_resource_response_bytes` — MCP reads of `lekton://docs/` documents.
- `lekton_mcp_search_top_score`, `lekton_mcp_search_zero_results_total` — best cosine score of each MCP `search_documents` call; a low score marks a likely documentation gap.

Example Prometheus scrape config (token via a `Bearer` credentials file or `authorization`):

```yaml
scrape_configs:
  - job_name: lekton
    metrics_path: /metrics
    authorization:
      type: Bearer
      credentials: "<random-secret>"   # omit if metrics_token is unset
    static_configs:
      - targets: ["lekton:3000"]
```

---

## MCP Protocol Versions

The `/mcp` endpoint speaks the versions of the MCP specification up to
`2025-11-25`, which begin with an `initialize` request.

- With `mcp.stateful_mode = true` (the default), the server answers `initialize`
  with the version the client asks for and keeps a session in memory. Several
  replicas need sticky sessions.
- With `mcp.stateful_mode = false` there are no sessions, and `initialize` always
  answers `2025-03-26`. Tools work the same.

Version `2026-07-28` removes `initialize` and sessions, and is not supported yet:
it needs `rmcp` 3. A request in that version gets HTTP 400 with a plain text
body, on which clients that also know an older version start again with
`initialize`. Clients that know only `2026-07-28` cannot connect.

Tools that return JSON do so twice: as text, and as `structuredContent` for
clients on `2025-06-18` or later, where a list is in `results`. Read-only tools
are marked with `readOnlyHint`, so that clients can run them without asking.

---

## MongoDB

### AI usage report identities

The admin AI usage report resolves user IDs to their current account email when
the report loads. It keeps the recorded ID as a fallback for missing accounts,
blank emails or lookup failures; the ID is also available on hover. Machine
tokens, anonymous calls and background work keep their existing labels.
Built-in demo accounts resolve to their demo email only while demo mode is enabled.
The admin-only `ListTopConsumers` server function includes an optional
`actor_email` alongside `actor_id`; usage events continue to store IDs.

### Embedding cache

`embedding_cache` stores one vector per chunk text and *namespace*
(`model|dimensions|hash|purpose`, in the `model` field). The hash covers the
endpoint and the prefix, and the purpose is `document` or `query`. Changing the
embedding model, dimensions, URL, Vertex project or a prefix starts a new
namespace; the old one is never read again but stays on disk, and it is usually
most of the database.

*Admin → Data Maintenance → Embedding cache* lists the namespaces with their
entry count and an approximate size, marks the ones the running configuration
uses, and deletes the selected unused ones after a confirmation. Namespaces in
use cannot be deleted (the server refuses the whole request). Counting reads
only the `(hash, model)` index; deleting fetches only the entries it removes.
MongoDB reuses the freed space for new data but does not shrink its files; run
`compact` on the collection to return it to the operating system.

### Backup

```bash
# Point-in-time dump (mongodump)
mongodump \
  --uri "$LKN__DATABASE__URI" \
  --db lekton \
  --out /backups/mongo/$(date +%Y-%m-%d)

# Compress
tar -czf /backups/mongo/$(date +%Y-%m-%d).tar.gz /backups/mongo/$(date +%Y-%m-%d)
```

Recommended: daily dump + weekly upload to S3. Keep at least 30 daily and 12 weekly snapshots.

### Restore

```bash
mongorestore \
  --uri "$LKN__DATABASE__URI" \
  --db lekton \
  /backups/mongo/<date>/<db>/
```

**Note:** restoring drops the existing collection if `--drop` is passed. Verify with a staging instance first.

---

## S3 / Garage / MinIO

Document content, assets, and prompt files are stored in the bucket configured via `LKN__STORAGE__BUCKET`.

### Backup

Enable versioning on the bucket and replicate to a secondary region or separate cluster. With Garage:

```bash
# Mirror to secondary cluster (rclone)
rclone sync garage:lekton-bucket garage-secondary:lekton-bucket-backup \
  --config /etc/rclone.conf
```

### Recovery

```bash
# Restore a single object
rclone copy garage:lekton-bucket/docs/my-doc.md ./

# Full restore
rclone sync garage:lekton-bucket-backup garage:lekton-bucket \
  --config /etc/rclone.conf
```

---

## Qdrant

Vector embeddings are stored in the collection configured via `LKN__RAG__QDRANT_COLLECTION` (default: `docs_collection`).

### Snapshot (backup)

```bash
# Create a snapshot via Qdrant REST API
curl -X POST "http://localhost:6333/collections/lekton/snapshots"
# → returns { "result": { "name": "lekton-<timestamp>.snapshot", ... } }

# Download the snapshot
curl -o /backups/qdrant/lekton-$(date +%Y-%m-%d).snapshot \
  "http://localhost:6333/collections/lekton/snapshots/lekton-<timestamp>.snapshot"
```

### Recovery

```bash
# Upload and restore a snapshot
curl -X POST "http://localhost:6333/collections/lekton/snapshots/upload" \
  -H "Content-Type: multipart/form-data" \
  -F "snapshot=@/backups/qdrant/lekton-<date>.snapshot"
```

If the collection is corrupt or missing, trigger a full re-index via the admin panel
(`/admin/settings` → *RAG* → *Re-index*) or via the API:

```bash
curl -X POST http://localhost/api/v1/admin/rag/reindex \
  -H "Authorization: Bearer $SERVICE_TOKEN"
```

### Upgrading

Qdrant only guarantees compatibility between consecutive minor versions, for both the storage and the client. Lekton uses `qdrant-client` 1.19 and is tested against Qdrant 1.19. To upgrade a server running 1.17:

1. Take a snapshot (see above).
2. Upgrade Qdrant to the latest 1.18.x and wait until every collection reports `green` (`GET /collections/lekton`). Do not skip 1.18: Qdrant does not support upgrading across more than one minor version.
3. Deploy the new Lekton version.
4. Upgrade Qdrant to 1.19.x.

Re-indexing instead of upgrading recomputes every embedding, which costs embedding-provider credits.

---

## Meilisearch

The search index is derived from MongoDB and can always be rebuilt with a full re-index (`/admin/settings` → *Search* → *Re-index*, or `POST /api/v1/admin/search/reindex` as an administrator).

### Full-text indexing

Each document has one entry, searchable by title, preview, slug, tags and its full plain-text body (`content`). That is also the attribute order Meilisearch's ranking uses once matched words, typos and proximity tie, so a title match usually outranks a body-only one, but a body containing every query word can outrank a title containing one. Portal search requests return every field except `content`; a body-only match comes back as a cropped snippet of about 24 words, with the usual highlight ranges. Hybrid chat retrieval asks only for slugs. Meilisearch indexes at most 65,535 word positions per attribute, so the tail of a very large document is not searchable.

Meilisearch therefore stores the full text of every indexed document, including restricted and draft ones. Lekton filters each search by the reader's access levels, but anyone holding the Meilisearch API key, a dump or a snapshot can read every body, and the index uses more disk. Tenant tokens cannot restrict which attributes a search returns, so a client searching Meilisearch directly would see whole bodies of the documents it may read; Lekton does not issue such tokens today.

Startup applies the index settings in the background; a search re-index applies them first and waits up to 60 seconds for Meilisearch to confirm them. A failure is logged and, during a re-index, shown as the job's last error. Changing searchable attributes makes Meilisearch re-process all stored entries, so searches use the old settings for a while after the first upgraded start.

Extracted attachment text has its own index, `attachment_chunks`, with one entry per PDF page (or per plain-text file). Each entry is searchable by preview, filename, linking document title and the page's full text (`content`), in that order; searches return every field except `content`, with the same 24-word snippet and highlight ranges as documents. Hybrid chat retrieval does not read this index: attachment passages reach chat only through vector search. The search re-index applies this index's settings too.

**After upgrading attachment full-text search, run one search re-index** from Admin → Settings, or authenticated `POST /api/v1/admin/search/reindex`, then poll `GET /api/v1/admin/search/reindex/status`. Existing indexed attachments with settled extraction hashes are backfilled from their original S3 bytes using plain-text decoding or the PDF native text layer (`libpdfium` required). Only pages missing `content` are updated; ACLs and links are preserved under the attachment lock. This path never invokes a VLM or embeddings and never writes Qdrant. Logs report `filled` and `unrecoverable` page totals; failures appear in the job status. Unrecoverable pages count as skipped attachments in job status.

A native page must reproduce its stored preview before its full text is accepted. Otherwise the page keeps its searchable preview and is marked with empty `content` so repeated search reindexes do not extract it again. Recovering these pages requires an explicitly chosen reprocessing operation: a RAG reindex force-extracts attachments and may invoke configured VLM transcription for sparse/scanned PDF pages plus embeddings for chunks. It is not required for the free backfill. No exact paid cost can be inferred from extraction hashes: transcription provenance is not recorded. Budget using the number of sparse/scanned pages, the configured VLM's per-image/token rates and embedding tokens before choosing that operation.

**After upgrading to full-body search, run one search re-index.** Entries written earlier have no `content`: they stay searchable by title, preview, slug and tags, but body-only words do not match until the re-index rewrites them. Saving or syncing an unchanged document does not, so do not wait for routine syncs. The re-index reads stored bodies from S3; it needs no embedding calls and does not touch Qdrant.

### Upgrading

Lekton is tested against Meilisearch 1.54.3. A Meilisearch database only opens with the version that created it, so a new image needs one of:

- **In-place upgrade**: take a snapshot (`POST /snapshots`), then start the new version with `MEILI_UPGRADE_DB=true` (`docker-compose.yml` sets it). Works for databases created by Meilisearch 1.12 or later; the upgrade is not atomic, so keep the snapshot until it succeeds.
- **Dump/import**: on the old server, `POST /dumps`, wait for its task to succeed, then copy the resulting `.dump` file. Stop the old server and start 1.54.3 with an empty data directory and `--import-dump /path/to/file.dump`. Keep the old directory for rollback. A snapshot is a backup for the same version, not a cross-version import.
- **Fresh index**: start the new version on an empty data directory and run a full search re-index if MongoDB/S3 can reconstruct every index you need.

For a server on **1.17**, first back up and verify the snapshot task completed,
then stop it and start **1.54.3** with `MEILI_UPGRADE_DB=true`; monitor the
`UpgradeDatabase` task until it succeeds before resuming writes. The target
version uses `--upgrade-db` (stabilized in 1.51); earlier targets used
`--experimental-dumpless-upgrade`. If startup rejects the database, use the
old binary to export a dump and follow dump/import above. See the
[official upgrade procedure](https://www.meilisearch.com/docs/resources/migration/updating)
and review version-specific warnings before the upgrade. No operational
upgrade is performed by Lekton's Mongo migrations.

---

## Service token rotation

Service tokens are stored hashed in MongoDB (`service_tokens` collection). The raw token is shown only once at creation.

**Rotation procedure:**

1. Create a new token via the admin panel or API, noting the raw value.
2. With the source registry on, add it to each source the old one publishes in **Admin → Sources**.
3. Update all consumers (CI pipelines, sync agents) to use the new token.
4. Deactivate the old token via the admin panel (`/admin/settings` → *Service Tokens* → *Deactivate*).
5. Verify consumers work, then optionally delete the old token from the DB.

If you skip step 2, the new token is refused until the old one is deactivated.
It then takes over each source at its next publication, if its scopes cover
all the source's pages.

With the source registry off, two active tokens cannot have overlapping
scopes: deactivate the old token first; pipelines fail until they use the new
one.

### Token scopes

A new token must name at least the first level of each path, such as `docs/*`;
`*` is refused. Existing `*` tokens keep working.

With the source registry on, several tokens may cover the same paths. Sources
keep their pages apart, but attachments, prompts and schemas belong to no
source: any writable token whose scopes match can overwrite them. Keep scopes
as narrow as the pipeline allows.

### Retiring the shared `LKN__AUTH__SERVICE_TOKEN`

The environment token can write anywhere and is recorded in the Audit Log only
as `legacy`. To replace it, with the source registry on:

1. In **Admin → Sources**, look for sources marked **no publishing token**:
   the environment token, or tokens covering only part of a source, may still
   publish them. The Audit Log (**CI publications**, actor `legacy`) shows
   which ones used it.
2. Give their pipelines a scoped service token. A source is bound at the next
   sync and then refuses the environment token.
3. When no `legacy` publications remain, unset the variable and restart. Lekton
   then accepts only scoped service tokens.

**Emergency revocation** (token compromised):

```bash
# Direct MongoDB — deactivate immediately without waiting for UI
mongosh "$LKN__DATABASE__URI" --eval '
  db.getSiblingDB("lekton").service_tokens.updateOne(
    { _id: "<token-id>" },
    { $set: { is_active: false } }
  )
'
```

---

## JWT secret rotation

The JWT secret (`LKN__AUTH__JWT_SECRET`) signs all access and refresh tokens. Rotating it invalidates all existing sessions immediately.

1. Generate a new secret: `openssl rand -base64 64`
2. Update the secret in your secrets manager / environment.
3. Restart all Lekton instances. All users will be logged out on next request and must re-authenticate.

---

## Dependency security auditing

`cargo deny` (configured in `deny.toml`) checks RustSec advisories, license compatibility, and crate provenance. It runs:

- On every push to `main` and `feat/*` branches.
- Weekly on Monday at 06:00 UTC (`.github/workflows/deny.yml`).

The `[advisories]` section in `deny.toml` already covers both advisories and licenses — no separate `cargo audit` step is needed.
The dependency graph is resolved with all features enabled (`[graph] all-features = true`), so the server (`ssr`) and browser (`hydrate`) dependencies are both audited.

To run locally:

```bash
cargo deny check advisories
cargo deny check licenses
```

When a new advisory appears, either upgrade the affected crate or add a justified `ignore` entry in `deny.toml`.

Dependabot (`.github/dependabot.yml`) opens weekly update PRs for GitHub Actions, Cargo and npm, grouping minor and patch updates. It skips the `wasm-bindgen` crates, which must match the `wasm-bindgen-cli` pinned in CI and the Dockerfile, and minor `qdrant-client` updates, which must follow the Qdrant server (see [Qdrant upgrading](#upgrading)).

The npm packages are only used at build time: Mermaid and the schema viewers are copied as prebuilt bundles, so `npm audit` reports on build tooling and on the versions of those bundles.

### Accepted advisories

Advisories without a patched release are accepted only after weighing their impact:

| Advisory | Introduced by | Impact | Options |
|----------|---------------|--------|---------|
| RUSTSEC-2023-0071 (`rsa` timing side channel) | `openidconnect` 4 | Lekton only verifies RS256 ID-token signatures with public keys; the attack needs private-key operations. | Move to `rsa` 0.10 once it is stable and `openidconnect` adopts it. |
| GHSA-866g-f22w-33x8 (low, `@ai-sdk/provider-utils` resource consumption) | `@scalar/api-reference` → `@scalar/agent-chat`, which pins `ai` 6.0.33 | The Scalar agent chat is not configured by Lekton; the shipped viewer is Scalar's prebuilt bundle, so an npm override would not change it. | Wait for a Scalar release that bumps the pin, or pass `agent: { disabled: true }` to the viewer. |

## Data maintenance

Administrators can use **Settings → Data Maintenance** to inspect embedding-cache
namespaces, purge selected unused namespaces, and run a read-only consistency
report across MongoDB, S3, Meilisearch and Qdrant. Active cache namespaces are
protected on the server even when RAG is temporarily disabled. Sizes are estimates; namespace counts do not load vectors.
The report caps samples at 20 per category. Disabled or unavailable indexes are
reported as skipped, and concurrent imports can produce temporary findings.
It does not delete or repair anything. Inline editor images have no Mongo owner
and are listed separately rather than treated as unowned objects to delete.
Active documents that share a source path and content hash under different
slugs (usually stale copies from an import made before source ids) are listed
as an informational finding; archive the stale copy by hand once confirmed.

`LKN__STORAGE__REVISION_KEEP_LAST` controls the number of historical revisions kept
per slug: the default is **10**, an omitted setting uses that default, and **0**
keeps unlimited history. This counts outgoing historical bodies, not the current
document. Revision numbers keep increasing because the newest revision is retained.
Outgoing bodies must be successfully archived to S3 before a revision is recorded
and retention runs. Read errors, missing bodies and archive write errors are logged;
ingestion continues without adding a broken revision or pruning valid history.
Changing the limit applies when the next revision is created. To apply it to all
existing history, preview retention in Data Maintenance, then confirm the sweep.
The count is a preview; concurrent edits may change it before the sweep runs.
Pruning removes each Mongo row first and then its S3 object, preserving objects
still referenced by other revisions (legacy escaped slug keys can collide). Failures are logged
and never fail ingestion; S3 failures leave orphan objects visible in the report.
A save from the web editor archives the body it replaces in the same way, but is
refused when that body cannot be read or archived. The portal has no page to browse
or restore revisions: read the old body from S3, at the `s3_key` of its row in the
`document_revisions` collection.

Before upgrading, back up MongoDB if legacy permission grants must be retained: migration
`023` permanently drops the unused `user_permissions` collection. No application code
reads that collection. Retention previews fail on unreadable revision records rather
than showing an incomplete deletion count; repair the records before confirming cleanup.

Legacy history keys escape slashes as underscores, so distinct slugs such as `a/b`
and `a_b` can share a key. The ownership check preserves recorded references, but
a concurrent archive upload before its Mongo row is created can still race pruning.
Avoid concurrent history cleanup and imports for these colliding legacy slugs.
