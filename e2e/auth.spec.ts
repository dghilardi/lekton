import { test, expect } from '@playwright/test';
import { loginAsAdmin, loginAsDemo, logout } from './helpers/auth';

test.describe('Authentication', () => {
  test('login page shows form', async ({ page }) => {
    await page.goto('/login');
    await expect(page.locator('#login-username')).toBeVisible();
    await expect(page.locator('#login-password')).toBeVisible();
    await expect(page.locator('button[type="submit"]', { hasText: 'Sign In' })).toBeVisible();
  });

  test('demo login succeeds', async ({ page }) => {
    await loginAsDemo(page);
    // User menu should show the user's name (rendered by WASM LocalResource)
    await expect(page.locator('text=Demo User')).toBeVisible({ timeout: 30_000 });
  });

  test('a slow role lookup does not block the signed-in menu', async ({ page }) => {
    const login = await page.request.post('/api/auth/login', { data: { username: 'demo', password: 'demo' } });
    expect(login.ok()).toBeTruthy();

    let release!: () => void;
    const pending = new Promise<void>(resolve => { release = resolve; });
    const hints = '**/api/get_navigation_hints*';
    await page.route(hints, async route => {
      await pending;
      await route.fulfill({ json: {
        can_reindex: true, can_read_audit: true, can_manage_access: true, can_manage_feedback: true,
      } });
    });
    const started = page.waitForRequest(hints);
    try {
      const response = await page.goto('/');
      expect(await response!.text()).toContain('aria-label="Open user menu"');
      await started;
      await page.getByRole('button', { name: 'Open user menu' }).click();
      await expect(page.getByRole('link', { name: 'Profile & Tokens' })).toBeVisible();
      await expect(page.getByRole('link', { name: 'Index Management' })).toHaveCount(0);
      await expect(page.getByRole('link', { name: 'Audit Log' })).toHaveCount(0);
      await expect(page.getByRole('link', { name: 'User Management' })).toHaveCount(0);
      await expect(page.getByRole('link', { name: 'Access Levels' })).toHaveCount(0);
      await expect(page.getByRole('link', { name: 'Documentation Feedback' })).toHaveCount(0);
    } finally {
      release();
    }
    await expect(page.getByRole('link', { name: 'Index Management' })).toBeVisible();
    await expect(page.getByRole('link', { name: 'Audit Log' })).toBeVisible();
    await expect(page.getByRole('link', { name: 'User Management' })).toBeVisible();
    await expect(page.getByRole('link', { name: 'Access Levels' })).toBeVisible();
    await expect(page.getByRole('link', { name: 'Documentation Feedback' })).toBeVisible();
  });

  test('feedback-only navigation opens the scoped list without the admin sidebar', async ({ page }) => {
    await page.route('**/api/get_navigation_hints*', route => route.fulfill({
      json: { can_reindex: false, can_read_audit: false, can_manage_access: false, can_manage_feedback: true },
    }));
    await page.route('**/api/list_documentation_feedback*', route => route.fulfill({
      json: route.request().url().includes('feedback_choices')
        ? []
        : { items: [], total: 0, page: 0, per_page: 20 },
    }));
    await loginAsDemo(page);
    await page.getByRole('button', { name: 'Open user menu' }).click();
    const feedback = page.getByRole('link', { name: 'Documentation Feedback' });
    await expect(feedback).toBeVisible();
    await expect(page.locator('a[href^="/admin/"]')).toHaveCount(1);
    await feedback.click();
    await expect(page.getByRole('heading', { name: 'No matching feedback items' })).toBeVisible();
    await expect(page.locator('a[href="/admin/tokens"]')).toHaveCount(0);

    await page.goto('/admin/tokens');
    await expect(page.getByRole('heading', { name: "You don't have access to this page" })).toBeVisible();
  });

  test('source navigation respects the feature flag and keeps account links private', async ({ page }) => {
    const directory: string[] = [];
    page.on('request', request => {
      if (request.url().includes('list_admin_users')) directory.push(request.url());
    });
    await page.route('**/api/get_navigation_hints*', route => route.fulfill({
      json: { can_reindex: false, can_read_audit: false, can_manage_sources: true, can_manage_feedback: true },
    }));
    await page.route('**/api/list_sources*', route => route.fulfill({
      json: [{
        id: 'api', display_name: 'API guides', document_count: 2, has_metadata: true,
        maintainers: [], review_enabled: true,
      }],
    }));
    await loginAsDemo(page);
    await page.getByRole('button', { name: 'Open user menu' }).click();
    await expect(page.getByRole('link', { name: 'Documentation Feedback' })).toBeVisible();
    const sources = page.getByRole('link', { name: 'Documentation Sources' });
    if (process.env.LKN__FEATURES__SOURCES === 'true') {
      await sources.click();
      await page.getByRole('button', { name: 'Edit API guides' }).click();
      await expect(page.getByLabel('Display name')).toBeVisible();
      await expect(page.getByText('Repository URL')).toHaveCount(0);
      await expect(page.getByText('Delete metadata')).toHaveCount(0);
      await expect(page.locator('main select')).toHaveCount(0);
    } else {
      await expect(sources).toHaveCount(0);
      await page.goto('/admin/sources');
      await expect(page.getByRole('heading', { name: 'Page not found' })).toBeVisible();
    }
    expect(directory).toEqual([]);
  });

  test('admin login shows admin badge', async ({ page }) => {
    await loginAsAdmin(page);
    // Should show "Admin" badge in user menu area (rendered by WASM LocalResource)
    await expect(page.locator('text=Admin').first()).toBeVisible({ timeout: 30_000 });
  });

  test('logout clears session', async ({ page }) => {
    await loginAsDemo(page);
    // Wait for WASM to render the user name before proceeding
    await expect(page.locator('text=Demo User')).toBeVisible({ timeout: 30_000 });
    await logout(page);
    // "Log In" link should reappear. Match it by name: while the home page
    // loads its navigation, "Get Started" briefly points at /login too.
    await expect(page.getByRole('link', { name: 'Log in', exact: true })).toBeVisible();
  });

  test('invalid credentials shows error', async ({ page }) => {
    await page.goto('/login');
    await page.waitForLoadState('load'); // ensure login.js defer script ran
    await page.fill('#login-username', 'demo');
    await page.fill('#login-password', 'wrongpassword');
    await page.click('button[type="submit"]');
    // Error message: login.js removes 'hidden' class on failed fetch
    await expect(page.locator('#login-error')).toBeVisible({ timeout: 10_000 });
  });
});
