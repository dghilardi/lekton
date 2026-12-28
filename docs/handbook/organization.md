# How Lekton organizes content

A team owns a repository. A pipeline publishes selected files. Readers see a portal organized by topic and access level, even when the pages come from several repositories.

## Follow one guide

| In Git | In Lekton |
| --- | --- |
| `docs/.lekton.yml` with `id: demo/payments-handbook` | A stable source for this collection of guides |
| `docs/payment-retries.md` | The source path, used to trace a page back to Git |
| `slug: payment-retries` | The reader URL `/docs/payment-retries` |
| `access_level: developer` | The audience allowed to read it |
| `service_owner: payments` | A team label for the page |

The checkout directory can change between builds. Keep the source ID constant. Choose distinct document slugs across repositories. A source owns its slugs across releases. A slug prefix helps organize several teams under one portal.

## Choose where to make a change

Edit a synchronized guide in Git, then run [the publishing job](ci.md). Use the [web editor](editor.md) for pages maintained directly in the portal. A release lets readers pin documentation to a product version. A revision preserves an earlier edit to one page.

API contracts and prompts have their own names, versions and permissions. A schema version can be deprecated while the guide that links to it remains current. Scope publishing credentials to avoid two pipelines overwriting the same shared name.

## Follow a read

The Axum server checks the caller’s access and looks up metadata in MongoDB. S3-compatible storage holds the content. Leptos renders the portal. Meilisearch and Qdrant provide optional indexes. An [MCP client](mcp.md) can read an authorized document even when the portal has no chat model.
