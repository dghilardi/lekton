import MarkdownIt from 'markdown-it';
import anchor from 'markdown-it-anchor';

const groups = {
  'Get started': ['demo', 'publish-from-git', 'organization', 'ci'],
  'Write and maintain guides': ['markdown', 'editor', 'releases', 'feedback'],
  'Share API contracts': ['schemas'],
  'Connect AI agents': ['mcp', 'prompts'],
  'Search and chat': ['search', 'chat', 'rag-evaluation', 'google-reranking'],
  'Manage access': ['authentication', 'access', 'sources', 'audit'],
  'Run in production': ['production', 'usage', 'operations', 'theming'],
  'Reference': ['cli', 'settings', 'api', 'mcp-tools', 'troubleshooting'],
};
const shared = ['operations', 'theming', 'rag-evaluation', 'google-reranking'];

const md = new MarkdownIt().use(anchor, {
  level: 2,
  slugify: text => text.toLowerCase().replace(/[^\w\s-]/g, '').trim().replace(/\s+/g, '-'),
});
const escape = md.utils.escapeHtml;
md.renderer.rules.table_open = () => '<table tabindex="0">';
md.renderer.rules.fence = (tokens, i) => {
  const { info, content } = tokens[i];
  const [language, filename] = info.trim().split(/\s+/);
  return `<div class="snippet"><div><span>${escape(filename || language || 'text')}</span>
    <button hidden aria-live="polite">Copy</button></div><pre tabindex="0"><code>${escape(content.trimEnd())}</code></pre></div>`;
};
md.renderer.rules.link_open = (tokens, i, options, env, renderer) => {
  const link = tokens[i];
  link.attrSet('href', link.attrGet('href').replace(/^(?:\.\.\/)?([\w-]+)\.md(?=#|$)/, '../$1/'));
  return renderer.renderToken(tokens, i, options);
};

const searchButton = `<button class="search-open" hidden aria-label="Search handbook">
  <svg class="icon" aria-hidden="true"><use href="#icon-search"/></svg><span>Search handbook</span><kbd>Ctrl K</kbd></button>`;

function article(slug, markdown, index) {
  const tokens = md.parse(markdown, {});
  const title = tokens[1].content;
  const outline = [];
  let section = { title, path: slug + '/', heading: '', text: '' };
  index.push(section);
  let html = '';
  let start = 0;
  const render = (from, to) => md.renderer.render(tokens.slice(from, to), md.options, {});
  for (const [i, token] of tokens.entries()) {
    if (token.type === 'heading_open' && token.tag === 'h2') {
      const id = token.attrGet('id');
      const heading = tokens[i + 1].content.replaceAll('`', '');
      outline.push(`<a href="#${id}">${escape(heading)}</a>`);
      section = { title, path: slug + '/#' + id, heading, text: '' };
      index.push(section);
    }
    if (slug === 'settings' && token.type === 'fence') {
      for (const [, key] of token.content.matchAll(/^(\w+) =/gm)) {
        section.text += 'LKN__' + section.heading.toUpperCase().replaceAll('.', '__') + '__' + key.toUpperCase() + ' ';
      }
    }
    if (token.content) section.text += token.content + ' ';
    // A named file immediately after a paragraph pairs the instructions with the file.
    if (token.type === 'fence' && token.info.includes(' ') && tokens[i - 3]?.type === 'paragraph_open') {
      html += render(start, i - 3) + `<div class="example">${render(i - 3, i + 1)}</div>`;
      start = i + 1;
    }
  }
  html += render(start);
  return { title, html, outline, description: tokens.find((t, i) => tokens[i - 1]?.type === 'paragraph_open')?.content.slice(0, 170) };
}

// Keep each section searchable by its TOML and environment names.
function settings(defaults) {
  return defaults.split(/(?=^\[\w)/m).slice(1).map(block => {
    const name = block.match(/^\[([^\]]+)\]/)[1];
    const prefix = 'LKN__' + name.toUpperCase().replaceAll('.', '__') + '__';
    return `\n## ${name}\n\nEnvironment prefix \`${prefix}\`\n\n\`\`\`toml\n${block.trim()}\n\`\`\`\n`;
  }).join('');
}

export async function buildHandbook(page, read) {
  const index = [];
  const guides = [];
  for (const [group, slugs] of Object.entries(groups)) {
    for (const slug of slugs) {
      const file = (shared.includes(slug) ? '' : 'handbook/') + slug + '.md';
      let source = await read('../docs/' + file);
      if (slug === 'settings') source += settings(await read('../config/default.toml'));
      guides.push({ slug, group, file, ...article(slug, source, index) });
    }
  }
  const groupId = group => group.toLowerCase().replaceAll(' ', '-');
  const home = {
    title: 'Lekton handbook', description: 'Publish guides from Git, connect your tools and run your own developer portal.',
    html: `<h1>Lekton handbook</h1><p>Start with a local portal. Publish a guide, change it in Git and check who can read the update.</p>
      <p><a class="first-guide" href="publish-from-git/">Publish your first guide from Git <svg class="icon inline-icon forward" aria-hidden="true"><use href="#icon-arrow"/></svg></a></p><div class="directory">`
      + Object.keys(groups).map(group => `<section><h2 id="${groupId(group)}">${escape(group)}</h2><ul>${guides.filter(g => g.group === group)
        .map(g => `<li><a href="${g.slug}/">${escape(g.title)}</a></li>`).join('')}</ul></section>`).join('') + '</div>',
  };
  for (const [i, guide] of [home, ...guides].entries()) {
    const base = i ? '../' : './';
    const link = g => `<a href="${base}${g.slug}/"${g === guide ? ' aria-current="page"' : ''}>${escape(g.title)}</a>`;
    const tree = Object.keys(groups).map(group => !i
      ? `<a href="#${groupId(group)}">${escape(group)}</a>`
      : `<details${guide.group === group ? ' open' : ''}>
      <summary>${escape(group)}</summary>${guides.filter(g => g.group === group).map(link).join('')}</details>`).join('');
    const topics = `<nav aria-label="Handbook topics"><a href="${base}">Handbook</a>${tree}</nav>`;
    const outline = guide.outline?.length ? `<nav aria-label="On this page"><strong>On this page</strong>${guide.outline.join('')}</nav>` : '';
    await page('docs/' + (i ? guide.slug + '/' : ''), guide.title + ' · Lekton', guide.description, searchButton,
      `<div class="handbook${i ? '' : ' directory-page'}">
        <aside class="topics">${topics}</aside>
        <div class="reading">
          <details class="compact-topics"><summary>Handbook topics</summary>${topics}</details>
          ${outline && `<details class="compact-outline"><summary>On this page</summary>${outline}</details>`}
          <article>${i ? `<div class="trail"><a href="../">Handbook</a> / ${escape(guide.group)}</div>` : ''}${guide.html}</article>
          ${i ? `<a class="edit" href="https://github.com/dghilardi/lekton/blob/main/docs/${guide.file}">View source on GitHub <svg class="icon inline-icon external" aria-hidden="true"><use href="#icon-arrow"/></svg></a>
          <nav class="pager" aria-label="Adjacent guides">
            ${i > 1 ? `<div><svg class="icon inline-icon back" aria-hidden="true"><use href="#icon-arrow"/></svg> Previous${link(guides[i - 2])}</div>` : ''}
            ${guides[i] ? `<div class="next">Next <svg class="icon inline-icon forward" aria-hidden="true"><use href="#icon-arrow"/></svg>${link(guides[i])}</div>` : ''}
          </nav>` : ''}
        </div>
        ${outline && `<aside class="outline">${outline}</aside>`}
      </div>
      <dialog id="handbook-search" aria-label="Search handbook" data-base="${base}">
        <form method="dialog"><input type="search" autofocus placeholder="Search guides, commands or settings" aria-label="Search handbook">
        <button>Close</button></form>
        <p role="status"></p><div class="results"></div>
      </dialog>`);
  }
  return index;
}
