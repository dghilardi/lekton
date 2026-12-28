import { test, expect } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';

// Warning badges, faint metadata, the AsyncAPI viewer's palette and small
// uppercase labels fell below WCAG AA in one or both themes.
const pages = ['/docs/getting-started', '/schemas/user-api', '/schemas/event-api', '/prompts', '/admin/tokens', '/profile'];

test.describe('text contrast and size', () => {
  test.beforeEach(async ({ page }) => {
    expect((await page.request.post('/api/auth/login', { data: { username: 'admin', password: 'admin' } })).ok()).toBeTruthy();
  });

  for (const theme of ['light', 'dark'] as const) {
    test(`text meets AA contrast in the ${theme} theme`, async ({ page }) => {
      test.setTimeout(120_000);
      await page.addInitScript(value => localStorage.setItem('lekton-theme', value), theme);
      const failures: string[] = [];
      for (const path of pages) {
        await page.goto(path);
        await page.waitForLoadState('networkidle');
        if (path === '/schemas/event-api') {
          await expect(page.locator('#asyncapi-viewer')).toContainText('Event API', { timeout: 20_000 });
        }
        const { violations } = await new AxeBuilder({ page }).withRules(['color-contrast']).analyze();
        for (const node of violations.flatMap(v => v.nodes)) {
          failures.push(`${path}: ${(node.any[0]?.data as { contrastRatio?: number })?.contrastRatio} ${node.target.join(' ')}`);
        }
      }
      expect(failures).toEqual([]);
    });
  }

  test('badges and table headers keep the case of what they hold', async ({ page }) => {
    await page.goto('/schemas/user-api');
    await expect(page.locator('.badge').first()).toHaveCSS('text-transform', 'none');
    await page.goto('/docs/e2e-wide-table');
    await expect(page.locator('.prose th').first()).toHaveCSS('text-transform', 'none');
  });

  test('the user menu says whether it is open and shows the email as written', async ({ page }) => {
    await page.goto('/schemas');
    const trigger = page.getByRole('button', { name: 'Open user menu' });
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');
    await expect(async () => {
      await trigger.blur();
      await trigger.focus();
      await expect(trigger).toHaveAttribute('aria-expanded', 'true', { timeout: 1_000 });
    }).toPass({ timeout: 20_000 });
    const email = page.locator('.dropdown', { has: trigger }).getByRole('listitem').first();
    await expect(email).toContainText('@');
    await expect(email).toHaveCSS('text-transform', 'none');
    await trigger.blur();
    await expect(trigger).toHaveAttribute('aria-expanded', 'false');
  });

  test('badges and header links stay legible in size and spacing', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/schemas/user-api');
    const badge = page.locator('.badge').first();
    await expect(badge).toBeVisible();
    expect(parseFloat(await badge.evaluate(el => getComputedStyle(el).fontSize))).toBeGreaterThanOrEqual(11);
    const link = page.locator('.lekton-header-link:visible').first();
    expect(parseFloat(await link.evaluate(el => getComputedStyle(el).fontSize))).toBeGreaterThanOrEqual(14);
    expect(await link.evaluate(el => getComputedStyle(el).letterSpacing)).toMatch(/^(normal|0px)$/);
  });
});
