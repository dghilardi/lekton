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
    await page.route('**/api/list_documentation_feedback*', route => route.fulfill({
      json: route.request().url().includes('feedback_choices')
        ? []
        : { items: [], total: 0, page: 0, per_page: 20 },
    }));
    const started = page.waitForRequest(hints);
    const adminLink = page.locator('header').getByRole('link', { name: 'Admin', exact: true });
    try {
      const response = await page.goto('/');
      expect(await response!.text()).toContain('aria-label="Open user menu"');
      await started;
      await page.getByRole('button', { name: 'Open user menu' }).click();
      await expect(page.getByRole('link', { name: 'Profile & Tokens' })).toBeVisible();
      await expect(adminLink).toHaveCount(0);
    } finally {
      release();
    }
    await expect(adminLink).toBeVisible();
    await expect(adminLink).toHaveAttribute('href', '/admin/documentation-feedback');
    await adminLink.click();

    const sidebar = page.locator('#portal-navigation');
    await expect(sidebar.getByRole('link', { name: 'Documentation Feedback' })).toBeVisible();
    await expect(sidebar.getByRole('link', { name: 'Access Levels' })).toBeVisible();
    await expect(sidebar.getByRole('link', { name: 'Users' })).toBeVisible();
    await expect(sidebar.getByRole('link', { name: 'Indexes' })).toBeVisible();
    await expect(sidebar.getByRole('link', { name: 'Audit Log' })).toBeVisible();
    await expect(sidebar.getByRole('link', { name: 'Service Tokens' })).toHaveCount(0);
    await expect(sidebar.getByRole('link', { name: 'Personal Tokens' })).toHaveCount(0);
    await expect(sidebar.getByRole('link', { name: 'Data Maintenance' })).toHaveCount(0);
  });

  test('feedback-only navigation opens the scoped list with a filtered admin sidebar', async ({ page }) => {
    await page.route('**/api/get_navigation_hints*', route => route.fulfill({
      json: { can_reindex: false, can_read_audit: false, can_manage_access: false, can_manage_feedback: true },
    }));
    await page.route('**/api/list_documentation_feedback*', route => route.fulfill({
      json: route.request().url().includes('feedback_choices')
        ? []
        : { items: [], total: 0, page: 0, per_page: 20 },
    }));
    await loginAsDemo(page);
    const adminLink = page.locator('header').getByRole('link', { name: 'Admin', exact: true });
    await expect(adminLink).toBeVisible();
    await expect(adminLink).toHaveAttribute('href', '/admin/documentation-feedback');
    await adminLink.click();
    await expect(page.getByRole('heading', { name: 'No matching feedback items' })).toBeVisible();

    const sidebar = page.locator('#portal-navigation');
    await expect(sidebar.getByRole('link', { name: 'Documentation Feedback' })).toBeVisible();
    await expect(sidebar.getByRole('link')).toHaveCount(1);
    await expect(page.locator('a[href="/admin/tokens"]')).toHaveCount(0);

    await page.goto('/admin/tokens');
    await expect(page.getByRole('heading', { name: "You don't have access to this page" })).toBeVisible();
    await expect(page.locator('a[href="/admin/tokens"]')).toHaveCount(0);
  });

  test('source navigation respects the feature flag and keeps account links private', async ({ page }) => {
    const directory: string[] = [];
    page.on('request', request => {
      if (request.url().includes('list_admin_users')) directory.push(request.url());
    });
    await page.route('**/api/get_navigation_hints*', route => route.fulfill({
      json: { can_reindex: false, can_read_audit: false, can_manage_sources: true, can_manage_feedback: true },
    }));
    await page.route('**/api/list_documentation_feedback*', route => route.fulfill({
      json: route.request().url().includes('feedback_choices')
        ? []
        : { items: [], total: 0, page: 0, per_page: 20 },
    }));
    await page.route('**/api/list_sources*', route => route.fulfill({
      json: [{
        id: 'api', display_name: 'API guides', document_count: 2, has_metadata: true,
        maintainers: [], review_enabled: true,
      }],
    }));
    await loginAsDemo(page);
    const adminLink = page.locator('header').getByRole('link', { name: 'Admin', exact: true });
    await expect(adminLink).toBeVisible();
    await adminLink.click();

    const sidebar = page.locator('#portal-navigation');
    await expect(sidebar.getByRole('link', { name: 'Documentation Feedback' })).toBeVisible();
    const sources = sidebar.getByRole('link', { name: 'Sources', exact: true });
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

  test('content-manager-only navigation keeps Create Page in the user menu without Admin', async ({ page }) => {
    await page.route('**/api/get_navigation_hints*', route => route.fulfill({
      json: {
        can_reindex: false,
        can_read_audit: false,
        can_manage_access: false,
        can_manage_sources: false,
        can_manage_feedback: false,
        can_edit_pages: true,
      },
    }));
    await loginAsDemo(page);
    await page.getByRole('button', { name: 'Open user menu' }).click();
    await expect(page.getByRole('link', { name: 'Create Page' })).toBeVisible();
    await expect(page.locator('header').getByRole('link', { name: 'Admin', exact: true })).toHaveCount(0);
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
