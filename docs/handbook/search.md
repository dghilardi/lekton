# Enable full-text search

Use Meilisearch when a reader knows a term, path or error code. It can match a word deep inside a page and return a snippet around it. No language model is required.

## Connect Meilisearch

Start a private Meilisearch instance. Configure an API key through `LKN__SEARCH__API_KEY`. Use an address reachable from the server. For the demo Compose network, the service name is `meilisearch`.

```dotenv
LKN__FEATURES__SEARCH=true
LKN__SEARCH__URL=http://meilisearch:7700
```

For a server running directly on the same host as a local Meilisearch container, use `http://localhost:7700`. Restart Lekton. Confirm `GET /health/ready` reports search as ready.

## Index existing pages

As a Super Admin or Platform Operator, start a search reindex from the admin settings. Wait for it to finish. The API equivalents are `POST /api/v1/admin/search/reindex` and `GET /api/v1/admin/search/reindex/status` with an authorized session.

## Check a body-only match

Search for a distinctive phrase from the [payment guide](publish-from-git.md), such as “after the first request”. Compare the preview with the source. Repeat with a public-only account and confirm the restricted result is absent.

Keep Meilisearch itself private. It stores complete text, including content the portal omits from snippets. A search reindex can backfill extractable PDF text. It does not transcribe scans or generate embeddings. See [full-text indexing](../operations.md#full-text-indexing).
