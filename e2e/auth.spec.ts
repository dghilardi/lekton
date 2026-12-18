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
      await route.fulfill({ json: { can_reindex: true, can_read_audit: true, can_manage_access: true } });
    });
    const started = page.waitForRequest(hints);
    try {
      const response = await page.goto('/');
      expect(await response!.text()).toContain('aria-label="Open user menu"');
      await started;
      await page.getByRole('button', { name: 'Open user menu' }).click();
      await expect(page.getByRole('link', { name: 'Profile & Tokens' })).toBeVisible();
      await expect(page.getByRole('link', { name: 'Index Management' })).toHaveCount(0);
      await expect(page.getByRole('link', { name: 'Role History' })).toHaveCount(0);
      await expect(page.getByRole('link', { name: 'User Management' })).toHaveCount(0);
      await expect(page.getByRole('link', { name: 'Access Levels' })).toHaveCount(0);
    } finally {
      release();
    }
    await expect(page.getByRole('link', { name: 'Index Management' })).toBeVisible();
    await expect(page.getByRole('link', { name: 'Role History' })).toBeVisible();
    await expect(page.getByRole('link', { name: 'User Management' })).toBeVisible();
    await expect(page.getByRole('link', { name: 'Access Levels' })).toBeVisible();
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
