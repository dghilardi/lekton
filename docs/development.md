# Develop Lekton locally

The server runs on Axum. Leptos renders the UI on the server and hydrates it
in the browser. Tailwind CSS and DaisyUI provide the application styles.
The [public website](website.md) has its own build and requires only Node.js.

## Prerequisites

-   [Rust](https://rustup.rs/) (stable toolchain)
-   [cargo-leptos](https://github.com/leptos-rs/cargo-leptos): `cargo install cargo-leptos --version 0.3.10 --locked` (the version used by CI and Docker). It downloads the `wasm-bindgen-cli` matching `Cargo.lock`. A globally installed `wasm-bindgen-cli` must match that version exactly.
-   [Node.js](https://nodejs.org/) — required for Mermaid diagram assets (`npm ci` before building). **If you only need to check the Rust backend** (no UI assets), you can skip Node.js by disabling the default `mermaid` feature: `cargo check --no-default-features --features ssr`.
-   [Docker](https://www.docker.com/) & [Docker Compose](https://docs.docker.com/compose/)

## Start a development server

From the repository root, run the setup script on a development machine
with the `docker-compose` command installed. Review any existing `.env` before
running it. The script installs frontend dependencies, starts the local
services and prepares demo configuration.

```bash
./scripts/setup-dev-env.sh
just dev
```

`just dev` loads `.env` and runs `cargo leptos watch`. Open
[localhost:3000](http://localhost:3000). To populate the local demo, run
`bash demo/load_demo.sh` from a second terminal. The sample credentials
are for local use only.

### Manual setup

With the Docker Compose plugin you can start only the required services.

```bash
npm ci
docker compose up -d mongodb garage garage-init
docker compose logs garage-init
```

Use [the environment example](../.env.example) to prepare a local `.env`.
Copy the bucket credentials from the Garage setup into the standard AWS
variables. Use `LKN__STORAGE__ENDPOINT=http://localhost:3900` and
`LKN__DATABASE__URI=mongodb://localhost:27017`. Keep demo authentication on,
and disable search, RAG and features requiring them unless you started
their dependencies. See [settings](handbook/settings.md),
[full-text search](handbook/search.md) and [chat](handbook/chat.md).

Run `just dev`, or export the environment before starting `cargo leptos watch`.
For a trusted shell-compatible file, use `set -a`, `source .env` and `set +a`.
Stop the server with Ctrl+C and run `docker compose down` to stop dependencies.

### Diagnose startup problems

- Missing DaisyUI or Mermaid assets usually mean `npm ci` has not run.
- For storage failures, check `docker compose ps -a` and the Garage initialization logs.
- Check for another server on port 3000 before changing `LEPTOS_SITE_ADDR`.
- For retrieval experiments, follow the [evaluation guide](rag-evaluation.md).
- For release packaging and serving compressed assets, see [operations](operations.md#release-build-pipeline).

## Run the tests

The project has three test suites. A [`justfile`](../justfile) is provided for convenience — it loads `.env` automatically so you don't need to `source` it manually.

| Suite | What it tests | Requirements |
|---|---|---|
| Unit | Pure logic (no I/O) | None |
| Integration | DB, S3, search via real containers | Docker |
| E2E | Full browser flows via Playwright | Docker + built app |

The integration test binary starts MongoDB, MinIO and Meilisearch once on
first use. Each fixture creates its own clients, database, bucket and search
indexes. The shared services keep test data in memory on tmpfs. Tests that
need Qdrant start it separately. The process removes the shared containers
on exit, including after test failures and even with
`TESTCONTAINERS_COMMAND=keep`. On Unix, the testcontainers watchdog also
handles Ctrl-C unless `keep` disables it.

The test harness uses its default parallelism. To limit concurrency on a
small machine, append `-- --test-threads=4` to the Cargo command below.

### With `just` (recommended)

```bash
# Unit tests only (fast)
just test

# Integration tests (starts testcontainers automatically)
just test-integration

# E2E tests (starts the server on :3000 if not already running)
just test-e2e

# Run a specific spec file or test name
just test-e2e e2e/search.spec.ts
just test-e2e --grep "Ctrl\+K"

# Interactive Playwright UI for debugging e2e tests
just test-e2e-ui

# All suites in sequence
just test-all
```

### Without `just`

```bash
# Install Node dependencies required by build.rs
npm ci

# Unit tests
cargo test --features ssr --lib

# Integration tests (filter with a module name such as test_auth::)
cargo test --features ssr --test integration

# E2E tests — server must be running on :3000 first
set -a
source .env
set +a
LKN__DATABASE__NAME=lekton_e2e LKN__AUTH__SERVICE_TOKEN=test-token LKN__SERVER__RATE_LIMIT_BURST=1000 LKN__AUTH__DEMO_MODE=true \
    cargo leptos serve &
npx playwright test
```

> **Tip:** Run `just e2e-logs` to inspect the server log if an e2e run fails at startup.

## Formatting

Rust code in this repository is expected to be formatted with `rustfmt` before review or merge.

```bash
# Apply formatting to the whole workspace
just fmt

# Verify formatting locally, matching CI
just fmt-check
```

GitHub Actions runs `cargo fmt --all --check` on pushes and pull requests, so unformatted Rust code will fail CI.
