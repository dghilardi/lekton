# REST API

Use [lekton-sync](cli.md) for routine publication. For a direct integration, start with the server health checks and a read that works for the intended audience. Feature-specific routes are available only when their features are enabled.

## Check a running instance

```bash
curl -fsS "$LEKTON_URL/health"
curl -fsS "$LEKTON_URL/health/ready"
curl -fsS "$LEKTON_URL/api/v1/schemas"
```

Liveness checks the process. Use readiness for traffic routing. The schema list shows only contracts available to the caller. A request without a session sees public data.

## Ingestion (service token)

| Method | Endpoint | Description |
|--------|----------|-------------|
| `POST` | `/api/v1/ingest` | Queue a document import and wait for its result |
| `POST` | `/api/v1/ingest/jobs/{id}/poll` | Long-poll a document import using the service token |
| `POST` | `/api/v1/sync` | Compute document delta (which docs need re-upload) |
| `POST` | `/api/v1/schemas` | Create/update a schema |
| `POST` | `/api/v1/schemas/sync` | Compute schema delta / archive missing versions |
| `POST` | `/api/v1/prompts/ingest` | Create/update a prompt |
| `POST` | `/api/v1/prompts/sync` | Compute prompt delta |
| `PUT` | `/api/v1/assets/{*key}` | Upload an asset |
| `POST` | `/api/v1/assets/check-hashes` | Check which asset hashes already exist |
| `POST` | `/api/v1/releases/finalize` | Verify a staged release manifest |
| `POST` | `/api/v1/releases/promote` | Move the latest alias |
| `POST` | `/api/v1/deliveries/last-sync` | Read the last synchronized reference |
| `POST` | `/api/v1/deliveries/complete` | Record completed deliveries |

For a local demo, try this request with the [demo environment](publish-from-git.md#4-preview-and-publish) exported. It creates a separate example page. Keep service tokens out of logs.

```bash
curl -fsS "$LEKTON_URL/api/v1/ingest" \
  -H 'Content-Type: application/json' \
  -H 'Lekton-Long-Polling: true' \
  --data-binary @- <<JSON
{
  "service_token": "$LEKTON_TOKEN",
  "slug": "api-example", "source_id": "demo/api-example",
  "source_path": "example.md", "title": "API example",
  "content": "A test page.", "service_owner": "payments",
  "access_level": "developer", "tags": ["example"]
}
JSON
```

A `202` response means the import is pending. [Poll the job](../operations.md#durable-document-imports) before marking the pipeline successful. Check `/docs/api-example` as an authorized reader.

## Read and search

| Method | Endpoint | Auth | Description |
|--------|----------|------|-------------|
| `GET` | `/api/v1/search?q=...` | Public (scoped) | Search titles, tags, slugs and full document bodies. Previews are cropped around the match (a body-only match shows a snippet around it); `title_matches` / `preview_matches` give the matched character ranges `[start, end)` |
| `GET` | `/api/v1/schemas` | Public (scoped) | List schemas |
| `GET` | `/api/v1/schemas/{name}?version={ver}` | Public (scoped) | Schema detail (no `version`) or artifact content |
| `GET` | `/api/v1/assets/{*key}` | Derived from referencing docs | Serve an asset |

## RAG Chat (authenticated user)

| Method | Endpoint | Description |
|--------|----------|-------------|
| `POST` | `/api/v1/rag/chat` | Streamed chat completion (SSE) over the corpus. `regenerate_message_id` (with `session_id`) replaces the session's last unfinished answer; the final `done` event carries the answer's `status` (`complete`, `interrupted`, `error`, `stopped`) |
| `GET` | `/api/v1/rag/sessions` | List the user's chat sessions |
| `DELETE` | `/api/v1/rag/sessions/{id}` | Delete a session |
| `GET` | `/api/v1/rag/sessions/{id}/messages` | Load a session's messages (each with its `status`) |
| `POST` | `/api/v1/rag/sessions/{id}/stop` | Stop the answer being generated in the session; the part already written is saved as `stopped`. Returns `{"stopped": bool}` |
| `POST`/`DELETE` | `/api/v1/rag/messages/{id}/feedback` | Submit / clear feedback on an answer |

## Personal Access Tokens (authenticated user)

| Method | Endpoint | Description |
|--------|----------|-------------|
| `GET`/`POST` | `/api/v1/user/pats` | List / create your PATs (used for MCP auth) |
| `PATCH`/`DELETE` | `/api/v1/user/pats/{id}` | Enable-disable / delete a PAT |

A PAT created with `limits` never exceeds them or its owner's current rights, and never acts as an administrator on MCP. Without `limits` it inherits all of its owner's current rights, as before. The profile page and the admin machine-token form create limited tokens by default and offer only the roles and levels the creator holds. Set `LKN__MCP__ALLOW_UNLIMITED_PATS=false` to retire tokens without limits: at the next start each one gets the limits that keep it working (its owner's roles, or every global role and non-system level for an administrator's or a full-admin machine token), and new ones cannot be created.

```json
{"name": "feedback agent",
 "limits": {"grants": [{"role": "feedback_manager", "scope": {"type": "source", "id": "payments"}}],
            "access_levels": ["internal"], "can_write": false}}
```

## Admin

| Method | Endpoint | Description |
|--------|----------|-------------|
| `GET`/`POST` | `/api/v1/admin/access-levels` | List / create access levels |
| `PUT`/`DELETE` | `/api/v1/admin/access-levels/{name}` | Update / delete an access level |
| `GET` | `/api/v1/admin/users`, `/api/v1/admin/users/{id}` | List users / get one |
| `PUT` | `/api/v1/admin/users/{id}/access-levels` | Set a user's granted access levels |
| `GET`/`PUT` | `/api/v1/admin/users/{id}/roles` | Inspect or replace another user's administrative roles (Super Admin) |
| `GET`/`POST` | `/api/v1/admin/service-tokens` | List / create CI/CD service tokens |
| `DELETE` | `/api/v1/admin/service-tokens/{id}` | Deactivate a service token |
| `GET` | `/api/v1/admin/pats`, `PATCH /…/pats/{id}` | List all PATs / toggle one |
| `POST` | `/api/v1/admin/{rag,search}/reindex` | Trigger a RAG / search re-index (poll `…/status`) |
| `POST` | `/api/v1/admin/schemas/reindex-endpoints` | Re-extract schema operations (poll `…/status`) |
| `GET` | `/api/v1/admin/rag/feedback` | Inspect chat feedback |

## Editor and files

| Method | Endpoint | Purpose |
| --- | --- | --- |
| `GET` | `/api/v1/assets` | Browse assets with administrative permission |
| `GET` | `/api/v1/image/{filename}` | Serve an uploaded image |
| `POST` | `/api/v1/upload-image`, `/api/v1/editor/upload-asset` | Upload with editor permissions |
| `DELETE` | `/api/v1/assets/{*key}` | Delete an asset as a Super Admin |
| `POST` | `/api/v1/document-upload/asset` | Upload a PDF through the guided form |
| `GET` | `/api/v1/document-upload/summary` | Stream a generated summary with RAG enabled |

## Authentication and MCP

| Method | Endpoint | Description |
|--------|----------|-------------|
| `GET` | `/auth/login`, `/auth/callback` | OAuth2/OIDC login flow (`POST /api/auth/login` in demo mode) |
| `POST` | `/auth/refresh`, `/auth/logout` | Rotate refresh token / log out |
| `GET` | `/auth/me` | Current authenticated user |
| — | `/mcp` | Model Context Protocol Streamable HTTP endpoint (PAT auth) |

Demo sessions use `GET /api/auth/me` and `POST /api/auth/logout`. The normal flow also supports `POST /auth/refresh/logout`. See [MCP tools and resources](mcp-tools.md).
