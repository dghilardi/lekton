# Lekton

**Many repos. One portal.**

Lekton is a self-hosted developer portal for guides, API contracts and prompts.
Teams publish from Git. Developers and their AI agents read the same sources
under the same access rules.

[Explore Lekton](https://d71.dev/lekton/) ·
[Handbook](https://d71.dev/lekton/docs/) ·
[Releases](https://github.com/dghilardi/lekton/releases)

<a href="https://d71.dev/lekton/">
  <img src="website/open-book.webp" width="440" alt="Git, code and Markdown come together in one open book">
</a>

## Follow a question back to Git

When a guide leaves a question unanswered, a reader or an MCP client can
report the gap. A maintainer can link the fix to a pull request. After review,
`lekton-sync` publishes the change and reports the delivery. The next reader
can check the answer against the updated guide.

[Walk through an example](https://d71.dev/lekton/#workflow) or
[connect an MCP client](https://d71.dev/lekton/docs/mcp/).

## Getting started

Use Git and Docker Compose on an isolated development machine. The demo
publishes local service ports and uses known credentials.

```bash
git clone https://github.com/dghilardi/lekton.git
cd lekton
docker compose up --build lekton demo-loader
```

Wait for the loader to finish. Open [localhost:3000](http://localhost:3000)
and sign in with `admin` / `admin`. Find **Payment Service API** in the
registry and inspect `POST /charges` in v2.

[Publish your first guide from Git](https://d71.dev/lekton/docs/publish-from-git/)
to add a missing policy, verify an update and compare access with a
public-only account. Stop the demo with Ctrl+C and `docker compose down`.

## Run your own portal

The core portal uses MongoDB and S3-compatible storage. Add Meilisearch for
full-text search or Qdrant and a model provider for retrieval and chat.
MCP document reads work without a hosted chat model.

- [Deploy a release](https://d71.dev/lekton/docs/production/) and [configure sign-in](https://d71.dev/lekton/docs/authentication/)
- [Publish from CI](https://d71.dev/lekton/docs/ci/) with [lekton-sync](cli/README.md)
- [Register API contracts](https://d71.dev/lekton/docs/schemas/) and [share prompts](https://d71.dev/lekton/docs/prompts/)
- [Server settings](https://d71.dev/lekton/docs/settings/) · [REST API](https://d71.dev/lekton/docs/api/) · [MCP tools](https://d71.dev/lekton/docs/mcp-tools/)

## Contribute

See [local development and testing](docs/development.md),
[the website guide](docs/website.md) and [contribution guidelines](CONTRIBUTING.md).

[Changelog](CHANGELOG.md) · [AGPL-3.0-or-later](LICENSE)
