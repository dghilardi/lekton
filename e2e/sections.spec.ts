import { test, expect, type APIRequestContext } from '@playwright/test';

const SERVICE_TOKEN = process.env.LKN__AUTH__SERVICE_TOKEN || 'test-token';

async function ingest(
  request: APIRequestContext,
  slug: string,
  title: string,
  parentSlug: string | null = null,
  // Hidden by default, so other specs' menus stay as seeded.
  { accessLevel = 'public', isHidden = true, content = `# ${title}\n\nSection body.` } = {},
) {
  const response = await request.post('/api/v1/ingest', {
    data: {
      service_token: SERVICE_TOKEN,
      slug,
      source_path: `sections/${slug.replace(/\/$/, '/index')}.md`,
      source_id: 'e2e-sections',
      title,
      content,
      access_level: accessLevel,
      service_owner: 'e2e-tests',
      tags: ['e2e'],
      order: 0,
      is_hidden: isHidden,
      parent_slug: parentSlug,
    },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

test.describe('Section landing pages', () => {
  test('a section index sent with a trailing slash is served at the section URL', async ({ page, request }) => {
    // What earlier lekton-sync releases sent for a prefixed root index.md.
    await ingest(request, 'e2e-section/', 'Section Index', 'e2e-section');
    await ingest(request, 'e2e-section/child', 'Section Child', 'e2e-section');

    const response = await page.goto('/docs/e2e-section');
    expect(response?.status()).toBe(200);
    await expect(page.getByRole('heading', { level: 1, name: 'Section Index' })).toBeVisible();
    await expect(page.getByText('Section body.')).toBeVisible();
  });

  test('a section without an index lists its pages under a heading, with no edit date', async ({ page, request }) => {
    // Listings skip hidden pages; an internal one stays out of anonymous menus.
    await ingest(request, 'api-docs/e2e-listing/first/page', 'Listed Page', null, { accessLevel: 'internal', isHidden: false });
    expect((await page.request.post('/api/auth/login', { data: { username: 'admin', password: 'admin' } })).ok()).toBeTruthy();

    await page.goto('/docs/api-docs/e2e-listing');
    await expect(page.getByRole('heading', { level: 1, name: 'E2e Listing' })).toBeVisible();
    await expect(page.getByText('1 page in this section.')).toBeVisible();
    await expect(page.locator('main').getByRole('link', { name: /First/ })).toHaveAttribute('href', '/docs/api-docs/e2e-listing/first');
    await expect(page.getByText('Last updated')).toHaveCount(0);
    // Cards, not a bulleted list: the prose list styles must not reach them.
    await expect(page.locator('main ul', { has: page.getByRole('link', { name: /First/ }) })).toHaveCSS('list-style-type', 'none');
  });
});

test.describe('Section sidebar', () => {
  // A large screen, too short for a whole branch of the tree.
  test.use({ viewport: { width: 1280, height: 400 } });

  test.beforeEach(async ({ page, request }) => {
    // Internal and under a seeded section: anonymous menus and the header stay as seeded.
    const listed = { accessLevel: 'internal', isHidden: false };
    await ingest(request, 'api-docs/e2e-tree/alpha', 'Alpha', null, listed);
    await ingest(request, 'api-docs/e2e-tree/alpha/one', 'Alpha One', null, {
      ...listed,
      content: '# Alpha One\n\nContinue with [the second page](/docs/api-docs/e2e-tree/alpha/two).',
    });
    await ingest(request, 'api-docs/e2e-tree/alpha/two', 'Alpha Two', null, listed);
    for (let i = 1; i <= 12; i++) {
      await ingest(request, `api-docs/e2e-tree/beta/page-${i}`, `Beta ${i}`, null, listed);
    }
    await ingest(request, 'architecture-overview/e2e-filed-elsewhere', 'Filed Elsewhere', 'api-docs', listed);
    expect((await page.request.post('/api/auth/login', { data: { username: 'admin', password: 'admin' } })).ok()).toBeTruthy();
  });

  test('it opens at the current page, and leaves the other groups to the reader', async ({ page }) => {
    const sidebar = page.getByRole('navigation', { name: 'Section navigation' });
    const entry = (name: string) => sidebar.getByRole('link', { name, exact: true });
    const alpha = sidebar.locator('summary', { hasText: 'Alpha' });
    await page.goto('/docs/api-docs/e2e-tree/beta/page-9');
    await expect(entry('Beta 9')).toHaveAttribute('aria-current', 'page');
    // The client scrolls the sidebar, so the page is interactive from here on.
    await expect(entry('Beta 9')).toBeInViewport();
    expect(await page.evaluate(() => window.scrollY)).toBe(0);
    await expect(entry('Alpha One')).toBeHidden();

    // A group opened by hand, and the one just left, are still open on the next page.
    await alpha.click();
    await entry('Alpha One').click();
    await expect(entry('Alpha One')).toHaveAttribute('aria-current', 'page');
    await expect(entry('Beta 9')).toBeVisible();

    // A link in the text opens the group of its page, even one closed by hand.
    await alpha.click();
    await expect(entry('Alpha One')).toBeHidden();
    await page.locator('article').getByRole('link', { name: 'the second page' }).click();
    await expect(entry('Alpha Two')).toHaveAttribute('aria-current', 'page');
    await expect(entry('Alpha Two')).toBeInViewport();
  });

  test('a group with a page of its own lists it first', async ({ page }) => {
    const sidebar = page.getByRole('navigation', { name: 'Section navigation' });
    const group = (name: string) => sidebar.locator('details details', { has: page.locator('summary', { hasText: name }) });
    await page.goto('/docs/api-docs/e2e-tree/alpha/one');
    await expect(group('Alpha').getByRole('link')).toHaveText(['Alpha', 'Alpha One', 'Alpha Two']);
    await group('Alpha').getByRole('link').first().click();
    await expect(page).toHaveURL(/\/docs\/api-docs\/e2e-tree\/alpha$/);
    await expect(group('Alpha').getByRole('link').first()).toHaveAttribute('aria-current', 'page');
    // Beta has pages but none of its own.
    await group('Beta').locator('summary').click();
    await expect(group('Beta').getByRole('link')).toHaveCount(12);
  });

  test('it shows the section a page is filed in, not the one in its address', async ({ page }) => {
    const sidebar = page.getByRole('navigation', { name: 'Section navigation' });
    await page.goto('/docs/architecture-overview/e2e-filed-elsewhere');
    await expect(sidebar.getByRole('link', { name: 'Filed Elsewhere' })).toHaveAttribute('aria-current', 'page');
    await expect(sidebar.getByRole('link', { name: 'Authentication API' })).toBeVisible();
    await expect(sidebar.getByRole('link', { name: 'Getting Started' })).toHaveCount(0);
  });
});

test('a page shows the title from its metadata when the text has none', async ({ page, request }) => {
  for (const [slug, content, titles] of [
    ['e2e-title/missing', 'Before every release.\n\n## Steps\n\nTag it.', ['Release Checklist']],
    ['e2e-title/lower-heading', '## Release Checklist\n\nTag it.', []],
    ['e2e-title/own', '# How to Release\n\nTag it.', ['How to Release']],
  ] as const) {
    await ingest(request, slug, 'Release Checklist', null, { content });
    await page.goto(`/docs/${slug}`);
    await expect(page.locator('article')).toContainText('Tag it.');
    await expect(page.locator('main').getByRole('heading', { level: 1 })).toHaveText([...titles]);
  }
});

test('Get Started opens the onboarding page', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByRole('link', { name: 'Get Started' })).toHaveAttribute('href', '/docs/getting-started');
});
