import { buildHandbook } from './handbook.mjs';
import { readFile, writeFile, mkdir, rm, cp } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { parseArgs } from 'node:util';
import { extractTheme } from './theme.mjs';
import { createSeo, normalizeSiteUrl } from './seo.mjs';

const options = resolve(process.argv[1]) === fileURLToPath(import.meta.url)
  ? parseArgs({ options: { 'site-url': { type: 'string' } } }).values : {};
const siteUrl = normalizeSiteUrl(options['site-url']);
const source = fileURLToPath(new URL('.', import.meta.url));
const destination = resolve(source, 'dist');
const read = path => readFile(resolve(source, path), 'utf8');
const layout = await read('layout.html');
const escape = value => String(value).replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('"', '&quot;');
const pages = [];

async function page(path, title, description, navigation, body) {
  const root = '../'.repeat(path.split('/').length - 1) || './';
  const seo = createSeo(path, { title, description }, siteUrl);
  const extras = path ? `<link rel="stylesheet" href="${root}assets/handbook.css">
  <script src="${root}assets/handbook.js" defer></script>` : '';
  const values = { extras, root, title, description, ...seo, navigation, body };
  const html = layout.replace(/\{\{(\w+)\}\}/g, (_, key) => {
    if (!Object.hasOwn(values, key)) throw new Error(`Missing template value: ${key}`);
    return ['extras', 'structuredData', 'navigation', 'body'].includes(key) ? values[key] : escape(values[key]);
  });
  const folder = resolve(destination, path);
  await mkdir(folder, { recursive: true });
  await writeFile(resolve(folder, 'index.html'), html);
  pages.push(seo.canonicalUrl);
}

await rm(destination, { recursive: true, force: true });
const assets = resolve(destination, 'assets');
await mkdir(assets, { recursive: true });
await writeFile(resolve(assets, 'theme.css'), extractTheme(await read('../style/tailwind.css')));
for (const name of ['screens', 'handbook.css', 'handbook.js', 'site.css', 'site.js', 'theme-init.js', 'social.png', 'open-book.webp', 'open-book.webp.json', '../public/favicon.svg']) {
  await cp(resolve(source, name), resolve(assets, name.split('/').at(-1)), { recursive: true });
}

await page('', 'Lekton — A self-hosted developer portal',
  'Bring guides, API specs and prompts from Git into one portal for your team and its AI agents. Turn missing answers into reviewed documentation.',
  '<a href="#product">Product</a><a href="#workflow" class="workflow-link">How it works</a>',
  await read('index.html'));

const index = await buildHandbook(page, read);
await writeFile(resolve(destination, 'docs/search.json'), JSON.stringify(index));

// Keep bookmarks to the former Italian landing page working.
await mkdir(resolve(destination, 'it'));
await writeFile(resolve(destination, 'it/index.html'), `<!doctype html>
<html lang="en"><meta charset="utf-8"><title>Lekton</title>
<link rel="canonical" href="${escape(siteUrl)}"><meta http-equiv="refresh" content="0;url=../">
<a href="../">Continue to Lekton in English</a></html>`);
await writeFile(resolve(destination, '.nojekyll'), '');
await writeFile(resolve(destination, 'sitemap.xml'), `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
${pages.map(url => `  <url><loc>${escape(url)}</loc></url>`).join('\n')}
</urlset>\n`);
console.log(`Built ${pages.length} pages → website/dist`);
