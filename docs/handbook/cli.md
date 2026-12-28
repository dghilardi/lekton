# lekton-sync reference

Scan a directory, ask the server which files changed and upload the difference. Download the matching [release](https://github.com/dghilardi/lekton/releases) or build from the checkout with `cargo install --path cli --locked`.

## Usage

```sh
lekton-sync [OPTIONS] [ROOT]
```

| Argument | Default | Description |
|---|---|---|
| `ROOT` | `.` | Root directory to scan for markdown files, prompt definitions, and schema manifests |
| `--archive-missing` | off | Archive absent documents, prompts and schema versions. Check a dry run first. |
| `--version <RELEASE>` | unset | Publish a [named documentation release](releases.md). Required after a source first publishes a release. |
| `--latest` | off | Move the latest alias after successfully publishing the named release. |
| `-h, --help` | — | Print command help. |
| `--ingest-timeout-seconds` | `1800` | Maximum total wait per document import, including long-polling |
| `--dry-run` | — | Show what would be done without making any changes |
| `--config <PATH>` | `<ROOT>/.lekton.yml` | Path to config file |
| `-v, --verbose` | — | Verbose output |

`ROOT` need not be the git repository root — e.g. `lekton-sync docs/` scans only that subdirectory. The "view source" link on synced documents is still built from the path relative to the repository root (detected via `git`, or by the nearest `.git` above `ROOT` when `git` is unavailable, as in the minimal distroless image), so it resolves correctly regardless of `ROOT` or the CLI's working directory.

On Windows, the scan root and Git root are canonicalized consistently so source paths stay repository-relative. If an older CLI stored absolute Windows paths, sync each affected release again with the updated CLI to refresh its source paths; the sync detects path changes even when the document content is unchanged.

The server also resolves relative links between previously imported documents that share the same absolute Windows workspace path, without rewriting stored data. A missing or incorrectly named target file still needs its Markdown link corrected.

## Environment variables

| Variable | Required | Description |
|---|---|---|
| `LEKTON_TOKEN` | Yes | Service token for authentication |
| `LEKTON_URL` | Unless configured in YAML | Base URL of the Lekton server |

The URL can also be set via `url` in `.lekton.yml`.

## Configuration file

Place a `.lekton.yml` file in the root directory (or pass `--config`) to set project-level defaults:

```yaml
id: payments/handbook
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
| `id` | Required. Stable source ID for this import. Keep it identical across runners. |
| `max_attachment_size_mb` | Local limit per attachment, 10 MB by default. |
| `url` | Base URL of the Lekton server (overridden by `LEKTON_URL`) |
| `default_access_level` | Fallback access level when not set in front matter |
| `default_service_owner` | Fallback service owner when not set in front matter |
| `slug_prefix` | Prefix prepended to every document slug; a root `index.md` takes the prefix itself (`protocols/my-service`), making it the section's landing page |
| `prompts_dir` | Directory containing prompt YAML files, relative to `ROOT` |
| `prompt_slug_prefix` | Prefix prepended to every prompt slug |
| `archive_missing` | Archive documents and prompts not found locally (overridden by `--archive-missing`) |
| `schemas_dir` | Directory containing schema manifests, relative to `ROOT` |
| `schema_name_prefix` | Prefix prepended to every schema name |
| `archive_missing_schemas` | Archive schema versions not found locally (overridden by `--archive-missing`) |
| `history.provider` | Where [delivery](#documentation-feedback-deliveries) trailers are read from: `git` or `none`. Omitted: `git` when available, otherwise `none` with a warning |
| `history.max_scan` | Commits read when the last sync reference is not in the history (default `100`) |

Use a [Markdown page](markdown.md), a [prompt definition](prompts.md) or a [schema manifest](schemas.md) under the scan root. A preview still needs server access and authentication.

## Interpret archive counts

A preview can list prompt and schema candidates outside your checkout, even when archiving is disabled. The CLI summary uses the size of the candidate list. Check the actual archive settings and the registry before concluding an item was removed. Use narrow service-token scopes and never enable archiving for a partial checkout.

## Docker images

From the repository root, build the minimal image or the CI image with Git and a shell.

```bash
docker build -f cli/Dockerfile --target runtime -t lekton-sync .
docker build -f cli/Dockerfile --target ci -t lekton-sync-ci .
```

With the two environment variables already exported, run from a trusted checkout. Mount its Git history too. Use a URL reachable from inside the container.

```bash
docker run --rm -e LEKTON_URL -e LEKTON_TOKEN \
  -v "$PWD:/workspace:ro" lekton-sync-ci --dry-run /workspace/docs
```

The minimal image omits Git. Use the CI variant when completing feedback deliveries. It marks mounted working directories as trusted.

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
