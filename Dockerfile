# =============================================================================
# Stage 1: Chef — prepare dependency recipe for caching
# =============================================================================
FROM rust:1.99-bookworm AS chef

# wasm-bindgen-cli must match the wasm-bindgen version in Cargo.lock (and the
# CI pins); installing it stops cargo-leptos from downloading one at build time.
RUN cargo install cargo-chef --version 0.1.78 --locked && \
    cargo install cargo-leptos --version 0.3.10 --locked && \
    cargo install wasm-bindgen-cli --version 0.2.129 --locked && \
    rustup target add wasm32-unknown-unknown

WORKDIR /app

# =============================================================================
# Stage 2: Planner — generate the dependency recipe
# =============================================================================
FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

# =============================================================================
# Stage 3: Builder — build dependencies then the application
# =============================================================================
FROM chef AS builder

# Install Node.js for Tailwind/DaisyUI
RUN curl -fsSL https://deb.nodesource.com/setup_22.x | bash - && \
    apt-get install -y nodejs

# Cache dependencies
COPY --from=planner /app/recipe.json recipe.json
COPY package.json package-lock.json ./
RUN npm ci
RUN cargo chef cook --release --recipe-path recipe.json --features ssr && \
    cargo chef cook --release --recipe-path recipe.json --target wasm32-unknown-unknown --features hydrate

# Copy source and build
COPY . .
RUN npm ci
RUN LEPTOS_HASH_FILES=true cargo leptos build --release
# Guarantee every served static asset is in target/site/js even when cargo
# considers the build up-to-date and skips the public/ -> target/site/ sync,
# then write the .br/.gz copies the server sends.
# Same script is used by the e2e workflow so the two environments never drift.
RUN bash scripts/stage-site-assets.sh

# =============================================================================
# Stage 4: Runtime — minimal image with just the binary
# =============================================================================
FROM debian:bookworm-slim AS runtime-base

RUN apt-get update && \
    apt-get install -y --no-install-recommends \
        ca-certificates \
        libssl3 \
        curl && \
    rm -rf /var/lib/apt/lists/*

# libpdfium for PDF attachment extraction (pdfium-render binds to it at runtime).
# Only needed when features.attachment_indexing is enabled with PDF uploads;
# absence degrades gracefully (PDF extraction fails, marking the asset).
# Pinned and checksummed for reproducible builds; bump both values together.
ARG PDFIUM_RELEASE=8125
ARG PDFIUM_SHA256=e1c3ce6e270cb5e0c20816b379ad9f2c1309972697c505f508de92bf5e7d6659
# Retries back off exponentially (1, 2, 4, 8, 16 s): GitHub release downloads
# fail transiently (e.g. 504).
RUN curl -fsSL --retry 5 --retry-all-errors "https://github.com/bblanchon/pdfium-binaries/releases/download/chromium%2F${PDFIUM_RELEASE}/pdfium-linux-x64.tgz" \
        -o /tmp/pdfium.tgz && \
    echo "${PDFIUM_SHA256}  /tmp/pdfium.tgz" | sha256sum -c - && \
    tar -xzf /tmp/pdfium.tgz -C /tmp lib/libpdfium.so && \
    mv /tmp/lib/libpdfium.so /usr/lib/libpdfium.so && \
    rm -rf /tmp/pdfium.tgz /tmp/lib && \
    ldconfig

WORKDIR /app

ENV LEPTOS_SITE_ADDR="0.0.0.0:3000"
ENV LEPTOS_SITE_ROOT="target/site"
EXPOSE 3000

CMD ["/app/lekton"]

# Release builds provide the artifacts from build-binaries.yml as a named
# context: --build-context release-artifacts=./artifacts. No Rust build runs.
FROM runtime-base AS release
COPY --from=release-artifacts --chmod=755 /bin-x86_64-unknown-linux-gnu/lekton /app/lekton
COPY --from=release-artifacts /site /app/target/site
COPY Cargo.toml /app/Cargo.toml
COPY public /app/public

# Keep a plain `docker build .` building from source.
FROM runtime-base AS runtime
COPY --from=builder /app/target/release/lekton /app/lekton
COPY --from=builder /app/target/site /app/target/site
COPY --from=builder /app/Cargo.toml /app/Cargo.toml
COPY --from=builder /app/public /app/public
