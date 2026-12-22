#!/usr/bin/env bash
#
# Stage all served static JS/CSS assets into the Leptos site root.
#
# Why this exists:
#   The server serves static files only from the Leptos site root (target/site).
#   cargo-leptos is supposed to sync public/ -> target/site/ during the build, and
#   build.rs generates the viewer/mermaid bundles into public/js from node_modules.
#   BOTH steps are skipped when cargo considers the build up-to-date (cached builds
#   in CI and Docker), which silently leaves assets missing from the served root and
#   produces 404s in production.
#
#   This script makes the served root complete and IDENTICAL across local, CI (e2e)
#   and Docker builds, with node_modules as the source of truth for generated bundles
#   (always present after `npm ci`, independent of cargo's build cache). It is the
#   single source of truth for asset staging — invoked from the Dockerfile and the
#   e2e workflow so the two environments can never drift apart again.
#
# Usage: scripts/stage-site-assets.sh [SITE_ROOT]   (default: target/site)
#
set -euo pipefail

SITE_ROOT="${1:-target/site}"
SITE_JS="${SITE_ROOT}/js"

mkdir -p "${SITE_JS}/chunks/mermaid.esm.min"

# 1. Committed static JS (mermaid-loader, tiptap, code-blocks, login, editor-assets).
#    Guarantees they reach the served root even when the cargo-leptos public/ sync is
#    skipped on a cached build.
cp -r public/js/. "${SITE_JS}/"

# 2. Generated bundles, copied straight from node_modules so they are present even
#    when build.rs was skipped on a cached build.
cp node_modules/mermaid/dist/mermaid.esm.min.mjs "${SITE_JS}/"
find node_modules/mermaid/dist/chunks/mermaid.esm.min -name '*.mjs' \
  -exec cp {} "${SITE_JS}/chunks/mermaid.esm.min/" \;
cp node_modules/@scalar/api-reference/dist/browser/standalone.js "${SITE_JS}/scalar-standalone.js"
cp node_modules/@scalar/api-reference/dist/style.css "${SITE_JS}/scalar-style.css"
cp node_modules/@asyncapi/react-component/browser/standalone/index.js "${SITE_JS}/asyncapi-standalone.js"
cp node_modules/@asyncapi/react-component/styles/default.min.css "${SITE_JS}/asyncapi-default.min.css"

# 3. Without the hashes the server would reference unhashed, uncacheable bundles.
if [ ! -f "${SITE_ROOT}/hash.txt" ]; then
  echo "ERROR: ${SITE_ROOT}/hash.txt is missing: build with LEPTOS_HASH_FILES=true" >&2
  exit 1
fi

# 4. Write the .br and .gz copies the server sends. This runs last because
#    `cargo leptos build --precompress` would miss the files staged above. Only
#    pkg/ and js/: deployments replace root files such as custom.css, and the
#    server would keep sending the compressed copy of the original.
node --input-type=module - "${SITE_ROOT}/pkg" "${SITE_JS}" <<'EOF'
import { readdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { brotliCompress, gzip } from 'node:zlib';

for (const dir of process.argv.slice(2)) {
  const files = (await readdir(dir, { recursive: true })).filter(f => /\.(js|mjs|css|wasm)$/.test(f));
  await Promise.all(files.map(async file => {
    const path = join(dir, file);
    const content = await readFile(path);
    await writeFile(`${path}.br`, await promisify(brotliCompress)(content));
    await writeFile(`${path}.gz`, await promisify(gzip)(content, { level: 9 }));
  }));
}
EOF

echo "Staged static assets into ${SITE_JS}"
