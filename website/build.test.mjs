import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { extractTheme } from './theme.mjs';
import { createSeo, normalizeSiteUrl, defaultSiteUrl } from './seo.mjs';

const stylesheet = await readFile(new URL('../style/tailwind.css', import.meta.url), 'utf8');

test('website theme follows application tokens without importing Tailwind or DaisyUI', () => {
  const theme = extractTheme(stylesheet);
  assert.match(theme, /\[data-theme="light"\]/);
  assert.match(theme, /\[data-theme="dark"\]/);
  assert.match(theme, /--lekton-font-family:\s*"Plus Jakarta Sans"/);
  assert.doesNotMatch(theme, /@plugin|@import "tailwindcss"/);
  const changed = stylesheet.replace('oklch(50%    0.19  64)', 'oklch(52% 0.17 64)');
  assert.match(extractTheme(changed), /--color-primary: oklch\(52% 0.17 64\);/);
});

test('missing theme tokens fail the build instead of publishing an unrelated fallback theme', () => {
  assert.throws(() => extractTheme(stylesheet.replaceAll('--color-primary:', '--removed-primary:')), /missing --color-primary/);
  assert.throws(() => extractTheme(stylesheet.replaceAll('[data-theme="dark"]', '[data-theme="removed"]')), /missing the dark variant/);
});

test('the English showcase is static, theme-aware and discoverable under the project prefix', async () => {
  execFileSync(process.execPath, [new URL('./build.mjs', import.meta.url).pathname]);
  const html = await readFile(new URL('./dist/index.html', import.meta.url), 'utf8');
  assert.match(html, /Many repos/);
  assert.match(html, /Illustrative demo/);
  assert.doesNotMatch(html, /\{\{\w+\}\}|hreflang="it"/);
  assert.ok(html.includes(`<link rel="canonical" href="${defaultSiteUrl}">`));
  assert.ok(html.includes(`<meta property="og:url" content="${defaultSiteUrl}">`));
  const graph = JSON.parse(html.match(/<script type="application\/ld\+json">(.*?)<\/script>/)[1])['@graph'];
  assert.equal(graph[1].inLanguage, 'en');
  assert.equal(graph[1].url, defaultSiteUrl);
  for (const screen of ['doc', 'api', 'prompt', 'search']) {
    for (const mode of ['light', 'dark']) {
      const path = `assets/screens/${screen}-${mode}.png`;
      assert.ok(html.includes('./' + path));
      const capture = await readFile(new URL('./dist/' + path, import.meta.url));
      assert.equal(capture.readUInt32BE(16), 1100);
      assert.equal(capture.readUInt32BE(20), 710);
    }
  }
  assert.equal(await readFile(new URL('./dist/.nojekyll', import.meta.url), 'utf8'), '');
  const sitemap = await readFile(new URL('./dist/sitemap.xml', import.meta.url), 'utf8');
  assert.ok(sitemap.includes(`<loc>${defaultSiteUrl}</loc>`));
  assert.ok(!sitemap.includes(`${defaultSiteUrl}it/`));
  assert.doesNotMatch(sitemap, /lastmod|localhost/);
  const favicon = await readFile(new URL('./dist/assets/favicon.svg', import.meta.url), 'utf8');
  const mark = favicon.match(/<path d="([^"]+)"/)[1];
  const homepage = await readFile(new URL('./dist/index.html', import.meta.url), 'utf8');
  const socialSource = await readFile(new URL('./social.svg', import.meta.url), 'utf8');
  assert.ok(homepage.includes(mark));
  assert.ok(socialSource.includes(mark));
  const socialImage = await readFile(new URL('./dist/assets/social.png', import.meta.url));
  assert.equal(socialImage.subarray(1, 4).toString(), 'PNG');
  assert.equal(socialImage.readUInt32BE(16), 1200);
  assert.equal(socialImage.readUInt32BE(20), 630);
});

test('deployment URL validation prevents ambiguous canonical and sitemap URLs', () => {
  assert.equal(normalizeSiteUrl('https://example.com/project'), 'https://example.com/project/');
  for (const invalid of ['not-a-url', 'http://example.com/', 'https://user:password@example.com/', 'https://example.com/?page=1', 'https://example.com/#section']) {
    assert.throws(() => normalizeSiteUrl(invalid));
  }
});

test('JSON-LD stays valid without allowing embedded script termination', () => {
  const title = 'Lekton </script><script>alert("example")</script>';
  const { structuredData } = createSeo('', { title }, defaultSiteUrl);
  assert.doesNotMatch(structuredData, /<script|<\/script/);
  assert.equal(JSON.parse(structuredData)['@graph'][1].name, title);
});

test('a custom deployment prefix updates metadata and sitemap while assets stay relative', async () => {
  try {
    execFileSync(process.execPath, [new URL('./build.mjs', import.meta.url).pathname, '--site-url', 'https://example.com/portal']);
    const html = await readFile(new URL('./dist/index.html', import.meta.url), 'utf8');
    assert.match(html, /rel="canonical" href="https:\/\/example.com\/portal\/"/);
    assert.match(html, /property="og:image" content="https:\/\/example.com\/portal\/assets\/social.png"/);
    assert.match(html, /href="\.\/assets\/site.css"/);
    const sitemap = await readFile(new URL('./dist/sitemap.xml', import.meta.url), 'utf8');
    assert.ok(sitemap.includes('<loc>https://example.com/portal/</loc>'));
    assert.ok(!sitemap.includes(defaultSiteUrl));
  } finally {
    execFileSync(process.execPath, [new URL('./build.mjs', import.meta.url).pathname]);
  }
});

test('all handbook links, sections and search results resolve within the project prefix', async () => {
  const dist = path => readFile(new URL('./dist/' + path, import.meta.url), 'utf8');
  const pages = new Map();
  for (const [, url] of (await dist('sitemap.xml')).matchAll(/<loc>(.*?)<\/loc>/g)) {
    const html = await dist(url.slice(defaultSiteUrl.length) + 'index.html');
    assert.ok(html.includes(`rel="canonical" href="${url}"`));
    assert.equal(html.match(/<h1[ >]/g)?.length, 1, url);
    const ids = [...html.matchAll(/\sid="([^"]+)"/g)].map(match => match[1]);
    assert.equal(new Set(ids).size, ids.length, `Duplicate ID on ${url}`);
    pages.set(url, html);
  }
  function check(href, base) {
    const target = new URL(href, base);
    if (target.origin !== new URL(defaultSiteUrl).origin) return;
    const id = target.hash.slice(1);
    target.hash = '';
    const html = pages.get(target.href);
    assert.ok(html && (!id || html.includes(`id="${id}"`)), `${base} → ${href}`);
  }
  for (const [url, html] of pages) {
    for (const [, href] of html.matchAll(/<a [^>]*href="([^"]+)"/g)) check(href, url);
  }
  const index = JSON.parse(await dist('docs/search.json'));
  for (const item of index) check(item.path, defaultSiteUrl + 'docs/');
  assert.match(pages.get(defaultSiteUrl + 'docs/publish-from-git/'), /lekton-import: true/);
  assert.ok(index.some(item => item.text.includes('lekton-sync --dry-run ./docs')));
});

test('the reference covers MCP tools, CLI options and embedded server defaults', async () => {
  const read = path => readFile(new URL(path, import.meta.url), 'utf8');
  const tools = await read('../src/mcp/server.rs');
  const reference = await read('../docs/handbook/mcp-tools.md');
  for (const [, name] of tools.matchAll(/^\s+name = "([a-z_]+)",/gm)) {
    assert.ok(reference.includes('`' + name + '`'), name);
  }
  const cli = await read('../docs/handbook/cli.md');
  const args = await read('../cli/src/main.rs');
  for (const [, field] of args.matchAll(/#\[arg\([^\]]*\blong\b[^\]]*\)\]\s+(\w+):/g)) {
    const option = '--' + field.replaceAll('_', '-');
    assert.ok(cli.includes(option), option);
  }
  const index = JSON.parse(await read('./dist/docs/search.json'));
  const defaults = await read('../config/default.toml');
  for (const [, name] of defaults.matchAll(/^\[([\w.]+)\]$/gm)) {
    assert.ok(index.some(item => item.path.startsWith('settings/') && item.heading === name), name);
  }
  assert.ok(index.some(item => item.path === 'settings/#features' && item.text.includes('LKN__FEATURES__DOC_VERSIONING')));
});
