# lekton-sync

Publish Markdown guides, API contracts and prompts from Git to a
[Lekton portal](https://dghilardi.github.io/lekton/). The CLI compares your
checkout with the server and uploads changed content.

## Install

Download the CLI matching your server from
[GitHub Releases](https://github.com/dghilardi/lekton/releases) or build it
from the Lekton repository root.

```bash
cargo install --path cli --locked
lekton-sync --help
```

## Publish a guide

Set `LEKTON_URL` to your portal’s base URL. Supply a scoped service token as
`LEKTON_TOKEN` through your shell or CI secret store. For a first local run,
follow [the demo tutorial](https://dghilardi.github.io/lekton/docs/publish-from-git/).

Give the source a stable ID in `docs/.lekton.yml`.

```yaml
id: payments/handbook
```

Create `docs/retries.md`. Only Markdown files with `lekton-import: true` are
selected for publication.

```markdown
---
lekton-import: true
title: Payment retries
summary: Explain how clients can safely retry a payment request.
slug: payments/retries
access_level: developer
service_owner: payments
---

Reuse the original idempotency key when retrying the same request.
```

Check the preview, then publish and open `/docs/payments/retries` as a reader
with access to the developer level.

```bash
lekton-sync --dry-run ./docs
lekton-sync ./docs
```

[CLI reference and Docker images](https://dghilardi.github.io/lekton/docs/cli/) ·
[Publish after a merge](https://dghilardi.github.io/lekton/docs/ci/) ·
[AGPL-3.0-or-later](https://github.com/dghilardi/lekton/blob/main/LICENSE)
