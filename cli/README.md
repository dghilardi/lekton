# lekton-sync

CLI tool to sync markdown documents, prompt definitions, and schema artifacts to a [Lekton](https://github.com/dghilardi/lekton) instance.

It scans a directory for `.md` files, prompt YAML files, and schema manifests, calls the Lekton sync APIs to compute the delta, and uploads only the content that has changed.

## Installation

```sh
cargo install lekton-sync
```

### Docker

Build the default minimal container image from the repository root:

```sh
docker build -f cli/Dockerfile -t lekton-sync .
```

Build a Jenkins-friendly variant with a `debian:bookworm-slim` runtime:

```sh
docker build -f cli/Dockerfile --target ci -t lekton-sync-ci .
```

Run it by mounting the documentation workspace and passing the usual environment variables:

```sh
docker run --rm \
  -e LEKTON_URL=https://lekton.example.com \
  -e LEKTON_TOKEN=your-service-token \
  -v "$PWD:/workspace" \
  lekton-sync /workspace
```

This image contains only the `lekton-sync` binary in a distroless runtime, so it fits well in documentation CI pipelines without installing Rust toolchains on the runner. It has no `git`, so it syncs documents but does not [complete documentation feedback deliveries](#documentation-feedback-deliveries).

When you need a shell-capable image for CI systems that keep sidecars alive with commands such as `sleep infinity`, or need deliveries completed, use the `ci` target instead. It ships the same `lekton-sync` binary on top of `debian:bookworm-slim`, with `git` installed and every mounted workspace trusted (`safe.directory`), since the workspace is usually owned by another user.

Tagged releases can also publish a ready-to-use Docker image via GitHub Actions:

```sh
docker run --rm \
  -e LEKTON_URL=https://lekton.example.com \
  -e LEKTON_TOKEN=your-service-token \
  -v "$PWD:/workspace" \
  docker.io/<your-dockerhub-namespace>/lekton-sync:0.13.0 /workspace
```

The publish workflow also builds a companion `lekton-sync-ci` image for Jenkins/Kubernetes-style runners.

## Usage

```sh
lekton-sync [OPTIONS] [ROOT]
```

| Argument | Default | Description |
|---|---|---|
| `ROOT` | `.` | Root directory to scan for markdown files, prompt definitions, and schema manifests |
| `--archive-missing` | — | Archive documents present in Lekton but not found locally |
| `--ingest-timeout-seconds` | `1800` | Maximum total wait per document import, including long-polling |
| `--dry-run` | — | Show what would be done without making any changes |
| `--config <PATH>` | `<ROOT>/.lekton.yml` | Path to config file |
| `-v, --verbose` | — | Verbose output |

`ROOT` need not be the git repository root — e.g. `lekton-sync docs/` scans only that subdirectory. The "view source" link on synced documents is still built from the path relative to the repository root (detected via `git`, or by the nearest `.git` above `ROOT` when `git` is unavailable, as in the minimal distroless image), so it resolves correctly regardless of `ROOT` or the CLI's working directory.

On Windows, the scan root and Git root are canonicalized consistently so source paths stay repository-relative. If an older CLI stored absolute Windows paths, sync each affected release again with the updated CLI to refresh its source paths; the sync detects path changes even when the document content is unchanged.

The server also resolves relative links between previously imported documents that share the same absolute Windows workspace path, without rewriting stored data. A missing or incorrectly named target file still needs its Markdown link corrected.

### Environment variables

| Variable | Required | Description |
|---|---|---|
| `LEKTON_TOKEN` | Yes | Service token for authentication |
| `LEKTON_URL` | Yes* | Base URL of the Lekton server |

*Can also be set via `url` in `.lekton.yml`.

## Document format

Each markdown file must have a YAML front matter block. Files without front matter are skipped.

```markdown
---
title: My Document
summary: Short summary used in MCP resource discovery
slug: optional/custom-slug        # defaults to file path relative to root
access_level: public               # defaults to "public"
service_owner: my-team             # optional
tags: [guide, onboarding]          # optional
order: 10                          # optional, for ordering within a section
is_hidden: false                   # optional
---

Document body...
```

The slug is derived from the file path relative to the root directory (e.g. `docs/guides/intro.md` → `docs/guides/intro`), unless overridden by the `slug` field in the front matter.

Supported document fields:

| Field | Required | Description |
|---|---|---|
| `title` | No | Human-readable title. Defaults to a humanized slug segment. Shown above the text when the body has no H1. |
| `summary` | No | Short summary used for MCP resource discovery. Recommended length: 50-200 characters. |
| `slug` | No | Explicit document slug. Defaults to title-derived slug, then path-derived slug. |
| `access_level` | No | Falls back to `default_access_level`, then `public`. |
| `service_owner` | No | Falls back to `default_service_owner`, then empty. |
| `tags` | No | Optional tags array. |
| `parent_slug` | No | Optional explicit parent slug. Defaults to the parent path segment. |
| `order` | No | Optional order within a section. Defaults to implicit filename order. |
| `is_hidden` | No | Hide from navigation while keeping direct access. Defaults to `false`. |

## Prompt format

Prompt definitions are loaded from `prompts/*.yaml` by default. This directory can be changed via `.lekton.yml`.

```yaml
name: Code Review
description: Review a patch before merge
owner: platform-team
access_level: developer
status: active
publish_to_mcp: true
default_primary: true
context_cost: medium
tags: [engineering, review]
variables:
  - name: diff
    description: Unified diff to inspect
    required: true
prompt_body: |
  Review the following diff:
  {{diff}}
```

Supported prompt fields:

| Field | Required | Description |
|---|---|---|
| `name` | No | Human-readable prompt name. Defaults to the file slug segment. |
| `description` | Yes | Short description shown in Lekton. |
| `owner` | Yes* | Owning team or service. Falls back to `default_service_owner` if configured. |
| `access_level` | No | Falls back to `default_access_level`, then `public`. |
| `status` | No | Prompt lifecycle status. Defaults to `active`. |
| `tags` | No | Optional tags array. |
| `variables` | No | Optional variable descriptors (`name`, `description`, `required`). |
| `publish_to_mcp` | No | Publish this prompt to MCP discovery/context. Defaults to `false`. |
| `default_primary` | No | Include in the default MCP context unless hidden by the user. Defaults to `false`. |
| `context_cost` | No | Prompt context weight hint. Defaults to `medium`. |
| `slug` | No | Overrides the slug derived from the prompt file path. |
| `lekton-import` | No | Set to `false` to skip the prompt. |
| `prompt_body` | Yes | Raw prompt body uploaded to Lekton. |

The prompt slug is derived from the path relative to the prompt directory and prefixed with `prompts/` by default (for example `prompts/code-review.yaml` → `prompts/code-review`).

## Configuration file

Place a `.lekton.yml` file in the root directory (or pass `--config`) to set project-level defaults:

```yaml
url: https://lekton.example.com
default_access_level: internal
default_service_owner: platform-team
slug_prefix: protocols/my-service
prompts_dir: prompts
prompt_slug_prefix: prompts
archive_missing: false
history:
  provider: git
  max_scan: 100
```

| Field | Description |
|---|---|
| `url` | Base URL of the Lekton server (overridden by `LEKTON_URL`) |
| `default_access_level` | Fallback access level when not set in front matter |
| `default_service_owner` | Fallback service owner when not set in front matter |
| `slug_prefix` | Prefix prepended to every document slug; a root `index.md` takes the prefix itself (`protocols/my-service`), making it the section's landing page |
| `prompts_dir` | Directory containing prompt YAML files, relative to `ROOT` |
| `prompt_slug_prefix` | Prefix prepended to every prompt slug |
| `archive_missing` | Archive documents not found locally (overridden by `--archive-missing`) |
| `schemas_dir` | Directory containing schema manifests, relative to `ROOT` |
| `schema_name_prefix` | Prefix prepended to every schema name |
| `archive_missing_schemas` | Archive schema versions not found locally (overridden by `--archive-missing`) |
| `history.provider` | Where [delivery](#documentation-feedback-deliveries) trailers are read from: `git` or `none`. Omitted: `git` when available, otherwise `none` with a warning |
| `history.max_scan` | Commits read when the last sync reference is not in the history (default `100`) |

## Documentation feedback deliveries

An agent fixing documentation feedback through Lekton's MCP server creates one delivery per repository it changes, and adds its trailer to the commit:

```text
docs: explain token rotation

Lekton-Delivery: lkd_0123456789abcdef0123456789abcdef
```

After a successful sync, `lekton-sync` reads the commit messages since the source's last sync, collects every `Lekton-Delivery:` line, and reports them to Lekton, which completes the matching pending deliveries. The line can sit anywhere in the message, so squash merges that keep the branch messages still work. The current commit is stored as the next starting point. `--dry-run` lists the deliveries it would complete.

- The first sync of a source, or one whose stored commit is not in the local history, reads the last `history.max_scan` commits. With a shallow clone, fetch enough history to cover the commits between two syncs (for example `fetch-depth: 0` in `actions/checkout`).
- `history.provider: none` reads no history: documents sync as usual and deliveries can be completed by hand.
- With `history.provider: git`, a folder that is not a git working tree, or a machine without `git`, fails the sync instead of silently skipping deliveries.
- A Lekton server that does not complete deliveries is skipped with a warning.

## Schema format

Schema versions are discovered from `lekton.schema.yml` manifests under `schemas/` by default.

```yaml
name: payment-api
schema_type: openapi
service_owner: payments
default_access_level: internal
tags: [payments, api]
versions:
  - file: openapi-v1.yaml
    version: 1.0.0
    status: deprecated
    access_level: public
  - file: openapi-v2.yaml
    version: 2.0.0
    status: stable
```

Supported manifest fields:

| Field | Required | Description |
|---|---|---|
| `name` | No | Schema name. Defaults to the manifest directory relative to `schemas_dir`. |
| `schema_type` | Yes | One of `openapi`, `asyncapi`, `jsonschema`. |
| `service_owner` | Yes* | Owning team/service. Falls back to `default_service_owner`. |
| `default_access_level` | No | Default applied to versions without `access_level`. |
| `tags` | No | Schema-level tags stored in Lekton metadata. |
| `versions[].file` | Yes | Relative path to the spec file from the manifest directory. |
| `versions[].version` | Yes | Semantic or release version string shown in the registry. |
| `versions[].status` | No | Version lifecycle: `stable`, `beta`, `deprecated`. Defaults to `stable`. |
| `versions[].access_level` | No | Per-version access level. Falls back to `default_access_level`, then project defaults, then `public`. |

The CLI computes separate content and metadata hashes for each schema version, calls `POST /api/v1/schemas/sync`, and uploads only new or changed versions.

## Example

```sh
export LEKTON_TOKEN=my-service-token
export LEKTON_URL=https://lekton.example.com

# Preview what would change
lekton-sync --dry-run ./docs

# Sync and archive documents/prompts no longer present locally
lekton-sync --archive-missing ./docs
```

### GitHub Actions example

```yaml
- name: Sync docs to Lekton
  run: |
    docker run --rm \
      -e LEKTON_URL="${{ secrets.LEKTON_URL }}" \
      -e LEKTON_TOKEN="${{ secrets.LEKTON_TOKEN }}" \
      -v "${{ github.workspace }}:/workspace" \
      docker.io/${{ secrets.DOCKERHUB_USERNAME }}/lekton-sync-ci:${{ github.ref_name }} \
      --archive-missing /workspace/docs
```

## License

AGPL-3.0

## Waiting for document imports

The CLI sends `Lekton-Long-Polling: true` when uploading documents. On servers
with durable imports, a pending upload returns `202` with a job ID; the CLI
polls that job until it succeeds or fails. `--verbose` prints the job ID and
whether it is queued or processing. A queued job is not counted as uploaded.
Release finalization and promotion happen only after the document loop succeeds.

`--ingest-timeout-seconds` bounds the entire upload/poll sequence for each
document (default 1800 seconds). A timeout fails the build but does not cancel
server work. Retry the same sync to recover: identical active requests share the
existing job; completed documents appear unchanged in the sync delta. A failed
job can be retried by uploading again.

Synchronous older servers remain supported; an explicit `indexed: false` response
also fails the new CLI. Older CLI versions that do not send
the header receive an explicit `409 ingest_pending` if a durable import exceeds
the server's wait, rather than reporting a pending import as successful. Update
the CLI to wait for those imports. Prompt, schema and asset APIs are unchanged.
