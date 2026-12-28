# Publish your first guide from Git

Put a payment retry policy in a Git repository, publish it to your local Lekton portal, then change one sentence and check that readers see the update. You'll use the same Payment Service API v2 that appears in the demo.

**What you'll need**

Git, Docker Compose, a shell such as Bash, and the `lekton-sync` binary from the [Lekton releases](https://github.com/dghilardi/lekton/releases). Use the CLI from the same release as your server. If you build the server from the latest checkout, you can build the matching CLI with `cargo install --path cli --locked` there. Run `lekton-sync --help` to check that it's on your path.

## 1. Start the demo

If you're already running the demo, skip to step 2. Otherwise, start in an empty working directory on an isolated machine. The demo exposes ports with known credentials.

```bash
git clone https://github.com/dghilardi/lekton.git
cd lekton
docker compose up --build lekton demo-loader
```

The first run builds Lekton. Wait for the demo loader to finish, then open [localhost:3000](http://localhost:3000) on the same computer. Sign in with `admin` / `admin`. Open the schema registry and look for **Payment Service API**.

In v2, `POST /charges` accepts an `Idempotency-Key`. The schema explains what the key does. How long does the service remember it? That's the detail you'll add to the guide.

## 2. Create a repository for the guide

Open a second terminal in a directory outside the Lekton checkout. Keep this terminal open for the rest of the tutorial.

```bash
git init payments-handbook
cd payments-handbook
mkdir docs
printf 'id: demo/payments-handbook\n' > docs/.lekton.yml
```

The CLI looks for `.lekton.yml` in the folder you sync. The `id` identifies this source across runs. Keep it stable when you move the checkout or publish from CI.

## 3. Write the missing policy

Create `docs/payment-retries.md` with the following content. The 24-hour window is fictional. Only Markdown files with `lekton-import: true` are imported. The slug keeps the URL stable if the title changes. The `developer` level limits who can read it.

```markdown docs/payment-retries.md
---
lekton-import: true
title: Retrying a payment
slug: payment-retries
summary: Check key lifetimes and handle conflicting retries.
access_level: developer
service_owner: payments
---

## How long is a key valid?

The example service retains each idempotency key for 24 hours
after the first request.
```

Commit the source configuration and the guide together.

```bash
git add docs/.lekton.yml docs/payment-retries.md
git commit -m "docs: explain the payment retry window"
```

## 4. Preview and publish

Use these credentials only with the local demo. Keep service tokens out of Git. For a shared environment, use a service token scoped to the documents your pipeline publishes.

```bash
export LEKTON_URL=http://localhost:3000
export LEKTON_TOKEN=demo-ingest-token
lekton-sync --dry-run ./docs
```

On the first run, look for one document to upload and zero to archive. The preview contacts your local server to compare the files. It leaves the portal unchanged.

```bash
lekton-sync ./docs
```

Open [Retrying a payment](http://localhost:3000/docs/payment-retries) as `admin`. Check that the page shows the 24-hour window. You can do this with search, chat and MCP turned off.

## 5. Verify an update

Add this sentence to the end of the guide.

> If the request body changes, the same key returns HTTP 409.

The demo API describes this response under `POST /charges`. Commit and publish the change.

```bash
git add docs/payment-retries.md
git commit -m "docs: explain the idempotency conflict"
lekton-sync ./docs
lekton-sync --dry-run ./docs
```

Reload the same link. The new sentence should appear. The final preview should report one unchanged document. Git records the edit and the sync command publishes it. You can run that command from CI after review.

**Check access**

In a private browser window, sign in with `public` / `public` and open the same link. This account should not see the guide's contents. Use the original window to check that the admin still can.

## If the guide doesn't appear

- **No documents found** — Check for `lekton-import: true` and make sure the Markdown begins with the opening `---` and has a closing `---`. Run the command from `payments-handbook`.
- **Missing source ID** — Check that `docs/.lekton.yml` contains `id: demo/payments-handbook`. The scan root is `./docs`.
- **Connection refused** — Check the first terminal for build or startup errors. Open the portal on the machine running Compose.
- **Access denied** — Use the demo service token for uploads and the admin account for reading. A personal MCP token serves a different purpose.

## Finish

Stop the foreground Compose process with Ctrl+C. To remove the demo containers, run `docker compose down` from the Lekton checkout. This keeps the named volumes. In the second terminal, run `unset LEKTON_TOKEN LEKTON_URL`.

**Next** — [Publish from CI after a merge](ci.md) or [read this guide through MCP](mcp.md).
