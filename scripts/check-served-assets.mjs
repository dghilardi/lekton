// Check that a running server built for release sends its static assets compressed,
// cacheable and complete. Run against every way Lekton is packaged (e2e, Docker, .deb).
//
// Usage: node scripts/check-served-assets.mjs BASE_URL
import assert from 'node:assert/strict';

const base = process.argv[2];
const IMMUTABLE = 'public, max-age=31536000, immutable';

const html = await (await fetch(base)).text();
const bundle = ['js', 'wasm', 'css'].map(ext => {
  const name = html.match(new RegExp(`/pkg/lekton\\.[\\w-]{22}\\.${ext}`))?.[0];
  assert(name, `the page must reference a hashed /pkg/ ${ext} file`);
  return [name, IMMUTABLE];
});
const loader = await (await fetch(base + bundle[0][0])).text();
const snippets = [...new Set(loader.match(/snippets\/[^'"]+/g))].map(path => [`/pkg/${path}`, 'no-cache']);
assert(snippets.length, 'the bundle must import its snippets');

const assets = [
  ...bundle,
  ...snippets,
  ['/js/mermaid-loader.js', 'public, max-age=3600'],
  ['/js/mermaid.esm.min.mjs', 'public, max-age=3600'],
  ['/js/tiptap-bundle.min.js?v=1', IMMUTABLE],
  ['/js/scalar-standalone.js?v=1', IMMUTABLE],
  ['/js/scalar-style.css?v=1', IMMUTABLE],
  ['/js/asyncapi-standalone.js?v=1', IMMUTABLE],
  ['/js/asyncapi-default.min.css?v=1', IMMUTABLE],
];
const types = { js: /javascript/, mjs: /javascript/, css: /^text\/css/, wasm: /^application\/wasm$/ };

for (const [path, cacheControl] of assets) {
  let original;
  const sizes = [];
  for (const [accept, encoding] of [['identity', null], ['gzip', 'gzip'], ['gzip, deflate, br', 'br']]) {
    const response = await fetch(base + path, { headers: { 'accept-encoding': accept } });
    const context = `${path} with Accept-Encoding: ${accept}`;
    assert.equal(response.status, 200, context);
    assert.equal(response.headers.get('content-encoding'), encoding, context);
    assert.equal(response.headers.get('cache-control'), cacheControl, context);
    assert.match(response.headers.get('vary'), /accept-encoding/, context);
    assert.match(response.headers.get('content-type'), types[path.split('?')[0].split('.').pop()], context);
    sizes.push(response.headers.get('content-length'));
    // fetch() decompresses: a stale .br or .gz would differ from the original.
    const body = Buffer.from(await response.arrayBuffer());
    original ??= body;
    assert(body.equals(original), `${context}: content differs from the original`);
  }
  console.log(`${path}: ${sizes[0]} bytes, gzip ${sizes[1]}, br ${sizes[2]}`);
}

const missing = await fetch(`${base}/pkg/lekton.AAAAAAAAAAAAAAAAAAAAAA.wasm`);
assert.equal(missing.status, 404);
assert.equal(missing.headers.get('cache-control'), null, 'errors must not be cached');
