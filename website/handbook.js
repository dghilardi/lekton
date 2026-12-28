const openSearch = document.querySelector('.search-open');
const dialog = document.querySelector('#handbook-search');
const field = dialog.querySelector('input');
const statusLine = dialog.querySelector('p');
const results = dialog.querySelector('.results');
let sections;

function search() {
  results.replaceChildren();
  if (!sections) return;
  const terms = field.value.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!terms.length) {
    statusLine.textContent = 'Try “service token” or “--dry-run”.';
    return;
  }
  const matches = sections.filter(item => terms.every(term => item.full.includes(term)))
    .sort((a, b) => score(b) - score(a)).slice(0, 12);
  function score(item) {
    return terms.filter(term => item.label.includes(term)).length;
  }
  statusLine.textContent = matches.length ? 'Matching sections' : 'No matches. Try a shorter phrase.';
  for (const { path, title, heading } of matches) {
    const link = document.createElement('a');
    link.href = dialog.dataset.base + path;
    link.textContent = heading ? title + ' / ' + heading : title;
    results.append(link);
  }
}

async function showSearch() {
  dialog.showModal();
  field.select();
  if (sections) return;
  statusLine.textContent = 'Loading handbook…';
  try {
    const response = await fetch(dialog.dataset.base + 'search.json');
    if (!response.ok) throw Error();
    sections = (await response.json()).map(item => {
      const label = (item.title + ' ' + item.heading).toLowerCase();
      return { ...item, label, full: label + ' ' + item.text.toLowerCase() };
    });
    search();
  } catch {
    statusLine.textContent = 'Search unavailable. Browse the handbook topics or reopen search to retry.';
  }
}

openSearch.hidden = false;
if (navigator.platform.startsWith('Mac')) openSearch.querySelector('kbd').textContent = '⌘ K';
openSearch.addEventListener('click', showSearch);
field.addEventListener('input', search);
field.addEventListener('keydown', event => {
  if (event.key === 'Enter' || event.key === 'ArrowDown') {
    event.preventDefault();
    if (event.key === 'Enter') results.firstElementChild?.click();
    else results.firstElementChild?.focus();
  }
});
results.addEventListener('click', () => dialog.close());
document.addEventListener('keydown', event => {
  if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
    event.preventDefault();
    showSearch();
  }
});

for (const button of document.querySelectorAll('.snippet button')) {
  button.hidden = false;
  const code = button.closest('.snippet').querySelector('code');
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(code.textContent);
      button.textContent = 'Copied';
    } catch {
      window.getSelection().selectAllChildren(code);
      button.textContent = 'Selected for manual copy';
    }
    setTimeout(() => { button.textContent = 'Copy'; }, 2500);
  });
}

const links = [...document.querySelectorAll('.outline a')];
const headings = links.map(link => document.getElementById(link.hash.slice(1)));
function updateOutline() {
  const active = headings.findLastIndex(heading => heading.getBoundingClientRect().top <= 96);
  links.forEach((link, i) => {
    if (i === active) link.setAttribute('aria-current', 'location');
    else link.removeAttribute('aria-current');
  });
}
window.addEventListener('scroll', updateOutline, { passive: true });
updateOutline();
