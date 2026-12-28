import { test, expect, type Page } from '@playwright/test';

/**
 * Click the theme toggle and wait until `data-theme` actually changes,
 * retrying to handle WASM hydration delay in CI.
 * Returns the new data-theme value.
 */
async function clickThemeToggleUntilChange(page: Page): Promise<string> {
  const themeToggle = page.getByRole('button', { name: /theme; switch to/ });
  const before = await page.locator('html').getAttribute('data-theme');

  for (let attempt = 0; attempt < 30; attempt++) {
    await themeToggle.scrollIntoViewIfNeeded();
    await themeToggle.click();
    await page.waitForTimeout(300);
    const after = await page.locator('html').getAttribute('data-theme');
    if (after !== before) return after!;
  }
  // Return current value even if unchanged (test will fail with a clear message)
  return (await page.locator('html').getAttribute('data-theme'))!;
}

test.describe('Theme', () => {
  test('toggle switches theme', async ({ page }) => {
    await page.goto('/');
    await page.waitForLoadState('networkidle');
    const themeToggle = page.getByRole('button', { name: /theme; switch to/ });
    await expect(themeToggle).toBeVisible();

    // First click: wait for WASM hydration + theme change (system→light or light→dark)
    const afterFirst = await clickThemeToggleUntilChange(page);

    // Second click should cycle to the next theme
    await themeToggle.scrollIntoViewIfNeeded();
    await themeToggle.click();
    await page.waitForTimeout(300);
    const afterSecond = await page.locator('html').getAttribute('data-theme');

    // After two successful clicks from system default, we should cycle through
    // system→light→dark. The first detected change confirms WASM works.
    expect(afterFirst).not.toEqual(afterSecond);
  });

  test('theme persists across page reload', async ({ page }) => {
    await page.goto('/');
    await page.waitForLoadState('networkidle');

    // Click until theme changes (ensures WASM hydrated)
    const themeAfterToggle = await clickThemeToggleUntilChange(page);

    // Reload the page
    await page.reload();
    await page.waitForLoadState('networkidle');

    const themeAfterReload = await page.locator('html').getAttribute('data-theme');
    expect(themeAfterReload).toEqual(themeAfterToggle);
  });

  test('the system theme follows the device without a reload', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'light' });
    await page.goto('/');
    const html = page.locator('html');
    await expect(html).toHaveAttribute('data-theme', 'light');
    await page.emulateMedia({ colorScheme: 'dark' });
    await expect(html).toHaveAttribute('data-theme', 'dark');
    // A theme chosen by the reader stays.
    await page.evaluate(() => localStorage.setItem('lekton-theme', 'dark'));
    await page.emulateMedia({ colorScheme: 'light' });
    await page.waitForTimeout(200);
    await expect(html).toHaveAttribute('data-theme', 'dark');
  });

  test('syntax colours follow --lekton-code-scheme, not the page theme', async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('lekton-theme', 'light'));
    await page.goto('/docs/mermaid-test');
    const keyword = page.locator('.prose pre .hl-storage').first();
    await expect(keyword).toHaveCSS('color', 'rgb(207, 34, 46)');
    // Dark code blocks in the light theme, as docs/theming.md suggests.
    await page.addStyleTag({ content: ':root { --lekton-code-scheme: dark; }' });
    await expect(keyword).toHaveCSS('color', 'rgb(255, 123, 114)');
  });
});
