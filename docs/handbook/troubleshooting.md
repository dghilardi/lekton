# Troubleshooting

Find the first step that failed. Check the same URL with the same account before changing access, rebuilding indexes or rerunning a job.

## The server will not start

Read the first configuration error in the server logs. Check the bucket, credentials, MongoDB connection and [feature dependencies](settings.md#feature-dependencies). In Compose use `docker compose ps -a` and `docker compose logs lekton garage-init`. A running process can still fail `GET /health/ready`.

## A file is missing after sync

Run `lekton-sync --dry-run --verbose ./docs` from the same commit as the pipeline. Check the root, `.lekton.yml` ID and `lekton-import: true`. Verify the slug prefix and any pinned release. Check the direct link as an authorized reader. A hidden page can be readable by URL, while a restricted page may return 404.

## A publication stalls or returns 409

Find the job ID in verbose output. A `202` means the server is still processing the import. The CLI timeout does not cancel it. Retry the same commit with a matching CLI. For `409 ingest_pending`, update the CLI to one that supports [durable imports](../operations.md#durable-document-imports). For a role assignment conflict, reload the current grants before saving again.

## CI receives an authorization error

Check the token’s scope against the complete slug, its enabled state and the source’s publishing-token list. A personal MCP token cannot substitute for an ingestion token. Use [the audit log](audit.md) to trace the request. Never paste credentials into an issue.

## Search or chat misses a known sentence

Verify the page is in the latest release and readable by the caller. Test [full-text search](search.md) separately from [retrieval](chat.md). Check each reindex status. For chat, compare the selected passages with the source before changing the generation model.

## An MCP client cannot read a guide

Check the public host against `mcp.allowed_hosts`. Reconnect with a valid PAT, check its limits and try `resources/list`. If a long-lived session expired, initialize a new one. See [Connect an MCP client](mcp.md).
