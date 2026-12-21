import { test, expect, type Page } from '@playwright/test';

// Delegated navigation hints used to be a LocalResource read inside Suspense
// boundaries. On a full page load the server and the client then rendered the
// navbar differently, and hydration panicked for signed-in non-admin readers.

async function login(page: Page, username: string) {
  const response = await page.request.post('/api/auth/login', { data: { username, password: username } });
  expect(response.ok()).toBeTruthy();
}

function collectHydrationErrors(page: Page) {
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', message => {
    if (message.type() === 'error' && /hydrat|panicked/i.test(message.text())) errors.push(message.text());
  });
  return errors;
}

const delegatePages = [
  { path: '/admin/audit', title: 'Audit Log', hints: { can_read_audit: true } },
  { path: '/admin/upload', title: 'Upload Document', hints: { can_upload_documents: true } },
];

test.describe('direct page loads hydrate', () => {
  for (const { path, title, hints } of delegatePages) {
    test(`${path} for a delegated reader`, async ({ page }) => {
      const errors = collectHydrationErrors(page);
      await login(page, 'demo');
      // The demo reader has no roles; grant the section through its hints.
      await page.route('**/api/get_navigation_hints*', route => route.fulfill({ json: { can_reindex: false, can_read_audit: false, ...hints } }));
      // The mismatch depended on server timing: load the page a few times.
      for (let i = 0; i < 3; i++) {
        await page.goto(path);
        await expect(page.getByRole('heading', { level: 1, name: title })).toBeVisible();
        await expect(page.getByText('Checking permissions…')).toHaveCount(0);
      }
      expect(errors).toEqual([]);
    });
  }

  test('a missing docs page for a signed-in reader', async ({ page }) => {
    const errors = collectHydrationErrors(page);
    await login(page, 'demo');
    await page.goto('/docs/does-not-exist');
    await expect(page.getByRole('heading', { level: 1, name: 'Page not found' })).toBeVisible();
    // The heading is server-rendered: wait for the client to hydrate.
    await page.waitForLoadState('networkidle');
    expect(errors).toEqual([]);
  });

  test('/admin/audit for a Super Admin', async ({ page }) => {
    const errors = collectHydrationErrors(page);
    await login(page, 'admin');
    await page.goto('/admin/audit');
    await expect(page.getByRole('heading', { level: 1, name: 'Audit Log' })).toBeVisible();
    await expect(page.getByRole('navigation', { name: 'Audit pages' })).toBeVisible({ timeout: 30_000 });
    expect(errors).toEqual([]);
  });
});
