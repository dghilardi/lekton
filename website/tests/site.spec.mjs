import { test, expect } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';

async function audit(page) {
  const result = await new AxeBuilder({ page }).withTags(['wcag2a', 'wcag2aa', 'wcag21aa']).analyze();
  expect(result.violations).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
}

for (const theme of ['light', 'dark']) {
  test(`showcase: ${theme} theme, accessibility and metadata`, async ({ page }) => {
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('response', r => { if (r.url().includes('127.0.0.1') && r.status() >= 400) errors.push(r.url()); });
    await page.emulateMedia({ colorScheme: theme });
    await page.goto('/lekton/');
    await expect(page.locator('html')).toHaveAttribute('data-theme', theme);
    await expect(page.locator('h1')).toHaveText('Many repos.One portal.');
    await expect(page.locator('.opening img')).toHaveJSProperty('naturalWidth', 1536);
    await expect(page.locator('link[rel="canonical"]')).toHaveAttribute('href', 'https://dghilardi.github.io/lekton/');
    await audit(page);
    expect(errors).toEqual([]);
  });
}

test('Italian bookmarks lead to the English showcase', async ({ page }) => {
  await page.goto('/lekton/it/');
  await expect(page).toHaveURL(/\/lekton\/$/);
});

test('native screenshot and story controls work without JavaScript', async ({ browser, baseURL }) => {
  const context = await browser.newContext({ javaScriptEnabled: false, baseURL });
  const page = await context.newPage();
  await page.goto('/lekton/');
  await page.locator('label[for="screen-search"]').click();
  await expect(page.locator('figure:visible')).toContainText('Docker');
  await page.locator('label[for="stage-4"]').click();
  await expect(page.locator('.scene:visible')).toContainText('24 hours');
  await context.close();
});

test('gallery keyboard navigation, enlarged capture, theme persistence and replay', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
  await page.goto('/lekton/');
  await page.locator('#screen-api').focus();
  for (const name of ['api', 'doc', 'prompt', 'search']) {
    if (name !== 'api') await page.keyboard.press('ArrowRight');
    await expect(page.locator('#screen-' + name)).toBeChecked();
    const active = page.locator('figure:visible img');
    await expect.poll(() => active.evaluate(img => img.naturalWidth)).toBe(1100);
    await expect.poll(() => active.evaluate(img => img.currentSrc)).toContain(name + '-dark.png');
  }
  await page.locator('[data-theme-toggle]').click();
  await expect.poll(() => page.locator('figure:visible img').evaluate(img => img.currentSrc)).toContain('search-light.png');
  await page.locator('.zoom').click();
  await expect(page.getByRole('dialog').locator('img')).toHaveAttribute('src', /search-light\.png$/);
  await page.keyboard.press('Escape');
  await expect(page.locator('.zoom')).toBeFocused();
  await page.reload();
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light');
  await page.locator('[data-theme-toggle]').click();
  await page.locator('[data-theme-toggle]').click();
  await expect(page.locator('html')).toHaveAttribute('data-theme-mode', 'system');
  for (const action of ['Report the gap', 'View proposed change', 'Show the sync', 'Ask again', 'Replay']) {
    await page.getByRole('button', { name: new RegExp(action) }).click();
  }
  await expect(page.locator('#stage-0')).toBeChecked();
});

test('narrow screens keep every view readable when storage is blocked', async ({ page }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.addInitScript(() => Object.defineProperty(window, 'localStorage', { get() { throw Error('blocked'); } }));
  await page.goto('/lekton/');
  await page.locator('[data-theme-toggle]').click();
  for (const width of [320, 390, 720]) {
    await page.setViewportSize({ width, height: 844 });
    for (const label of await page.locator('.gallery label span, .story label').all()) {
      await label.click();
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    }
  }
});
