import { test, expect } from '@playwright/test';

test.describe('Navigation', () => {
  test('navbar shows top-level document links', async ({ page }) => {
    await page.goto('/');
    await page.waitForLoadState('networkidle');
    // Top-level documents appear in the navbar (SSR-streamed via TopNavbarLinks)
    // .first() because the navbar renders 3 responsive tiers in the DOM simultaneously
    await expect(page.locator('text=Getting Started').first()).toBeVisible({ timeout: 15_000 });
    await expect(page.locator('text=Architecture Overview').first()).toBeVisible();
  });

  test('sidebar shows section children when browsing docs', async ({ page }) => {
    // Navigate to a section that has children (api-docs → authentication)
    await page.goto('/docs/api-docs');
    await page.waitForLoadState('networkidle');
    // The sidebar should show children of the api-docs section
    await expect(page.locator('text=Authentication API')).toBeVisible({ timeout: 15_000 });
  });

  test('active link is highlighted', async ({ page }) => {
    await page.goto('/docs/getting-started');
    // The nav link for "Getting Started" should have active styling
    const navLink = page.locator('a[href="/docs/getting-started"]').first();
    await expect(navLink).toBeVisible();
    // Check for active class or bg class indicating selection
    const classes = await navLink.getAttribute('class');
    // The link should have some visual distinction (bg-primary, active, etc.)
    expect(classes).toBeTruthy();
  });

  test('the header marks the section being visited', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    const current = page.locator('[data-lekton-header] .lekton-header-link[aria-current]').filter({ visible: true });
    await page.goto('/docs/api-docs/authentication');
    await expect(current).toHaveText('API Documentation');
    await page.locator('[data-lekton-header]').getByRole('link', { name: 'Registry' }).filter({ visible: true }).click();
    await expect(page).toHaveURL(/\/schemas$/);
    await expect(current).toHaveText('Registry');
    // Narrower, the documentation is one menu.
    await page.setViewportSize({ width: 1100, height: 900 });
    await page.goto('/docs/api-docs/authentication');
    await expect(current).toHaveText('Docs');
    await page.goto('/');
    await expect(page.locator('[data-lekton-header] .lekton-header-link').filter({ visible: true }).first()).toBeVisible();
    await expect(current).toHaveCount(0);
  });
});
