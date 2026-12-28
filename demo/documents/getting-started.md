# Getting Started with Lekton

Welcome to **Lekton** — your Internal Developer Portal. This guide will get you up and running in minutes.

## What is Lekton?

Lekton brings guides, API contracts and prompts from Git into one searchable portal. Your team reviews changes in Git and publishes them with `lekton-sync`.

## Explore the demo

Open **Payment Service API** in the registry and select version 2.0.0. Look for `POST /charges`. What happens if you reuse an idempotency key with a different request body?

## Publish a guide

Follow [Publish your first guide from Git](https://dghilardi.github.io/lekton/docs/publish-from-git/) to add a retry policy. Give the import a stable source ID in `docs/.lekton.yml` and include `lekton-import: true` in the Markdown front matter.

With `LEKTON_URL` and `LEKTON_TOKEN` set for your local demo, preview the changes, then publish.

```bash
lekton-sync --dry-run ./docs
lekton-sync ./docs
```

## Check access

Sign in as `admin` to read the new guide. In a separate private window sign in as `public` and check the same URL. The guide requires the developer level, so the public reader should not see the text.

## Publish from CI

Keep the service token in a CI secret and [run the CLI after review](https://dghilardi.github.io/lekton/docs/ci/). Use a personal token to [connect an MCP client](https://dghilardi.github.io/lekton/docs/mcp/).

## Next Steps

- Read the [Architecture Overview](/docs/architecture) to understand how Lekton works
- Check the [API Reference](/docs/api-reference) for full API documentation
- Review [Security & RBAC](/docs/security-rbac) for access control details
