import { test, expect, type Page } from '@playwright/test';

async function signInAsAdmin(page: Page) {
  expect((await page.request.post('/api/auth/login', { data: { username: 'admin', password: 'admin' } })).ok()).toBeTruthy();
}

test.describe('Administration', () => {
  test.beforeEach(async ({ page }) => {
    await signInAsAdmin(page);
    // Destructive actions ask in the page, never through the browser.
    page.on('dialog', dialog => { throw new Error(`unexpected browser ${dialog.type()} dialog`); });
  });

  test('a new service token is read-only unless write access is chosen', async ({ page }) => {
    await page.goto('/admin/tokens');
    const write = page.getByRole('checkbox', { name: /Allow Write Access/ });
    await expect(write).not.toBeChecked();
    await expect(page.getByText('Read only: this token cannot change content.')).toBeVisible();
    await expect(page.getByLabel('Token Name')).toBeVisible();
    await expect(page.getByLabel('Allowed Scopes')).toBeVisible();
  });

  test('deactivating a token asks in a named dialog that can be cancelled', async ({ page }) => {
    await page.goto('/admin/tokens');
    const unique = `e2e-confirm-${Date.now()}`;
    await expect(async () => {
      await page.getByLabel('Token Name').fill(unique);
      // Scopes may not overlap with another token's.
      await page.getByLabel('Allowed Scopes').fill(`${unique}/*`);
      await page.getByRole('button', { name: /Create Service Token/ }).click();
      await expect(page.getByRole('dialog', { name: 'Token Created' })).toBeVisible({ timeout: 2_000 });
    }).toPass({ timeout: 20_000 });
    await page.keyboard.press('Escape');

    const row = page.getByRole('row').filter({ hasText: unique });
    await row.getByRole('button', { name: 'Deactivate' }).click();
    const confirm = page.getByRole('dialog', { name: `Deactivate “${unique}”?` });
    await expect(confirm).toBeVisible();
    await expect(confirm.getByRole('button', { name: 'Cancel' })).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(confirm).toBeHidden();
    await expect(row.getByText('Active', { exact: true })).toBeVisible();

    await row.getByRole('button', { name: 'Deactivate' }).click();
    await confirm.getByRole('button', { name: 'Deactivate' }).click();
    await expect(row.getByText('Deactivated', { exact: true })).toBeVisible();
  });

  test('sections open to show what is inside, with the save button always in view', async ({ page }) => {
    // Internal, so that anonymous menus stay as seeded.
    const ingest = await page.request.post('/api/v1/ingest', {
      data: {
        service_token: process.env.LKN__AUTH__SERVICE_TOKEN || 'test-token', slug: 'api-docs/e2e-order/inner/page',
        source_path: 'order/page.md', source_id: 'e2e-order', title: 'Order Page', content: '# Order Page', access_level: 'internal',
        service_owner: 'e2e-tests', tags: [], order: 0, is_hidden: false, parent_slug: null,
      },
    });
    expect(ingest.ok()).toBeTruthy();
    await page.setViewportSize({ width: 1280, height: 420 });
    await page.goto('/admin/navigation');
    const sections = page.getByRole('button', { name: /^Subsections of / });
    await expect(sections.first()).toBeVisible({ timeout: 30_000 });
    const rows = page.locator('main [draggable="true"]');
    const closed = await rows.count();
    await expect(rows.getByText('Category', { exact: true })).toHaveCount(0);
    await expect(page.getByRole('button', { name: 'Save Order' })).toBeInViewport({ ratio: 1 });
    await sections.first().click();
    await expect(sections.first()).toHaveAttribute('aria-expanded', 'true');
    await expect(sections.first()).toBeFocused();
    expect(await rows.count()).toBeGreaterThan(closed);
    await sections.first().click();
    await expect(rows).toHaveCount(closed);
  });

  test('a page has the name it has in the menu', async ({ page }) => {
    await page.goto('/admin/tokens');
    const links = page.locator('[data-lekton-sidebar] a[href^="/admin/"]').filter({ visible: true });
    await expect(links.first()).toBeVisible({ timeout: 30_000 });
    for (const name of (await links.allInnerTexts()).map(text => text.trim())) {
      await links.filter({ hasText: name }).click();
      await expect(page.getByRole('heading', { level: 1 })).toHaveText(name);
    }
  });

  test('a full re-index asks first', async ({ page }) => {
    let started = 0;
    await page.route('**/api/trigger_schema_endpoint_reindex*', route => { started++; return route.continue(); });
    await page.goto('/admin/rag');
    const card = page.locator('.card').filter({ hasText: 'Schema Endpoint Re-index' });
    const confirm = page.getByRole('dialog', { name: 'Start Schema Endpoint Re-index?' });
    await expect(async () => {
      await card.getByRole('button', { name: 'Start Re-index' }).click();
      await expect(confirm).toBeVisible({ timeout: 1_000 });
    }).toPass({ timeout: 20_000 });
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    await expect(confirm).toBeHidden();
    expect(started).toBe(0);
    await card.getByRole('button', { name: 'Start Re-index' }).click();
    await confirm.getByRole('button', { name: 'Start' }).click();
    await expect(confirm).toBeHidden();
    await expect.poll(() => started).toBe(1);
  });

  test('Custom CSS points to the theme file it does not show', async ({ page }) => {
    await page.goto('/admin/css');
    await expect(page.getByRole('link', { name: 'open custom.css' })).toHaveAttribute('href', '/custom.css');
  });

  test('a failed list says so instead of leaving an empty panel', async ({ page }) => {
    await page.route('**/api/list_admin_users*', route => route.fulfill({ status: 500, contentType: 'text/plain', body: 'ServerError|Database unavailable' }));
    await page.goto('/admin/users');
    await expect(page.getByRole('alert')).toContainText('Users could not be loaded. Database unavailable');
  });
});
