import { test, expect, type APIRequestContext, type Page } from '@playwright/test';

const SERVICE_TOKEN = process.env.LKN__AUTH__SERVICE_TOKEN || 'test-token';
const SOURCE = 'e2e-home';

async function ingest(request: APIRequestContext, slug: string, title: string, accessLevel: string) {
  const response = await request.post('/api/v1/ingest', {
    data: {
      service_token: SERVICE_TOKEN,
      slug,
      source_path: `${slug}.md`,
      source_id: SOURCE,
      title,
      content: `# ${title}\n\nStart from the [onboarding guide](/docs/getting-started).`,
      access_level: accessLevel,
      service_owner: 'e2e-tests',
      tags: ['e2e'],
      order: 0,
      is_hidden: false,
      parent_slug: null,
    },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

async function archivePages(request: APIRequestContext) {
  const response = await request.post('/api/v1/sync', {
    data: { service_token: SERVICE_TOKEN, source_id: SOURCE, documents: [], archive_missing: true },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
}

const recentUpdates = (page: Page) =>
  page.locator('main section', { has: page.getByRole('heading', { name: 'Recently updated' }) });

test.describe('Home page', () => {
  // One worker: these tests share an import source, and archiving it would
  // remove the pages of another one still running.
  test.describe.configure({ mode: 'default' });

  test('loads and shows document list in navigation', async ({ page }) => {
    await page.goto('/');
    await page.waitForLoadState('networkidle');
    // Top-level documents should be visible in the navbar (SSR-streamed)
    // .first() because the navbar renders 3 responsive tiers in the DOM simultaneously
    await expect(page.locator('text=Getting Started').first()).toBeVisible({ timeout: 15_000 });
    await expect(page.locator('text=Architecture Overview').first()).toBeVisible();
  });

  test('search button with Ctrl+K hint is visible', async ({ page }) => {
    // 2xl breakpoint (1536px) is required for the full search bar with Ctrl+K hint
    await page.setViewportSize({ width: 1600, height: 900 });
    await page.goto('/');
    await page.waitForLoadState('networkidle');
    // The search trigger button should be visible in the navbar
    const searchButton = page.locator('button', { hasText: /search|ctrl.*k/i });
    await expect(searchButton.first()).toBeVisible();
  });

  test('anonymous user sees only public documents', async ({ page }) => {
    await page.goto('/');
    await page.waitForLoadState('networkidle');
    // Public docs should be visible
    // .first() because the navbar renders 3 responsive tiers in the DOM simultaneously
    await expect(page.locator('text=Getting Started').first()).toBeVisible();
    // Internal docs should NOT be visible (requires auth)
    await expect(page.locator('text=Internal Processes')).not.toBeVisible();
  });

  test('sections and recent updates list only the pages the reader can open', async ({ page, request }) => {
    const title = `Internal Endpoints ${Date.now()}`;
    await ingest(request, 'api-docs/e2e-internal-endpoints', title, 'internal');
    const card = page.locator('main li', { has: page.getByRole('heading', { name: 'API Documentation' }) });
    try {
      await page.goto('/');
      await expect(card.getByRole('link', { name: 'Authentication API' })).toHaveAttribute('href', '/docs/api-docs/authentication');
      await expect(recentUpdates(page)).toBeVisible();
      await expect(page.locator('main').getByRole('link', { name: title })).toHaveCount(0);

      expect((await page.request.post('/api/auth/login', { data: { username: 'admin', password: 'admin' } })).ok()).toBeTruthy();
      await page.goto('/');
      await expect(card.getByRole('link', { name: title })).toBeVisible();
      await expect(recentUpdates(page).getByRole('link', { name: title })).toBeVisible();
    } finally {
      await archivePages(request);
    }
  });

  test('a large import takes one row of the recent updates', async ({ page, request }) => {
    for (const name of ['', '/one', '/two', '/three', '/four']) {
      await ingest(request, `e2e-import/guide${name}`, `Imported guide${name}`, 'public');
    }
    try {
      await page.goto('/');
      const row = recentUpdates(page).getByRole('listitem').filter({ hasText: 'Imported guide' });
      await expect(row).toHaveCount(1);
      await expect(row.getByRole('link')).toHaveCount(2);
      await expect(row.getByRole('link').first()).toHaveAttribute('href', '/docs/e2e-import/guide');
      await expect(row).toContainText('+3 more');
      await expect(row).toContainText('· E2e Import');
    } finally {
      await archivePages(request);
    }
  });

  test('the `home` page takes the place of the welcome for readers who can open it', async ({ page, request }) => {
    const title = `Team Portal ${Date.now()}`;
    await ingest(request, 'home', title, 'loggeduser');
    const heading = page.locator('main').getByRole('heading', { level: 1 });
    try {
      await page.goto('/');
      await expect(heading).toHaveText('Welcome to Lekton');

      expect((await page.request.post('/api/auth/login', { data: { username: 'demo', password: 'demo' } })).ok()).toBeTruthy();
      await page.goto('/');
      await expect(heading).toHaveText(title);
      await expect(page.locator('main').getByRole('link', { name: 'onboarding guide' })).toHaveAttribute('href', '/docs/getting-started');
      await expect(page.getByRole('heading', { name: 'Browse by section' })).toBeVisible();
      // It is the home page, not one more entry of the menus.
      await expect(page.locator(`nav a, header a`, { hasText: title })).toHaveCount(0);

      // While an expired session is renewed, the welcome must not flash first.
      const session = (await page.context().cookies()).find(c => c.name === 'lekton_demo_user')!;
      await page.context().clearCookies({ name: 'lekton_demo_user' });
      expect(await (await page.request.get('/')).text()).not.toContain('Welcome to Lekton');
      await page.route('**/auth/refresh', async route => {
        await page.context().addCookies([session]);
        await route.fulfill({ status: 200, json: {} });
      });
      await page.goto('/');
      await expect(heading).toHaveText(title, { timeout: 20_000 });
    } finally {
      await archivePages(request);
    }
  });
});
