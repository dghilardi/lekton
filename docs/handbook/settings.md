# Server settings and feature flags

The server loads embedded defaults, then the optional `config/lekton.toml`, then environment overrides. Use double underscores for nesting. For example, `LKN__FEATURES__SEARCH=true` overrides `features.search`. Restart after a change.

## Values supplied at deployment

Set `LKN__STORAGE__BUCKET`. For custom S3 endpoints, set `LKN__STORAGE__ENDPOINT`. The AWS SDK reads standard credentials and `AWS_REGION`. MongoDB credentials can also be supplied through `LKN__DATABASE__USERNAME` and `LKN__DATABASE__PASSWORD`.

Configure [sign-in](authentication.md) and inject secrets separately. The optional shared `LKN__AUTH__SERVICE_TOKEN` has broad access. Prefer [scoped service tokens](sources.md). `LEPTOS_SITE_ADDR` and `LEPTOS_SITE_ROOT` configure the listener and static files. The [CLI](cli.md) uses `LEKTON_URL` and `LEKTON_TOKEN`.

## Feature dependencies

Search requires a Meilisearch URL. RAG requires Qdrant and an embedding backend. Hybrid retrieval requires search and RAG. Attachment indexing and Learn mode require RAG. Missing prerequisites can prevent startup. The editor, schema registry, MCP, prompts and feedback can be enabled independently.

The published reference below comes from [the embedded configuration](https://github.com/dghilardi/lekton/blob/main/config/default.toml). Commented examples are optional. For fields without defaults, consult the [typed settings](https://github.com/dghilardi/lekton/blob/main/src/config.rs).
