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
    await page.getByRole('button', { name: new RegExp(action) }).locator('svg').click();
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

for (const theme of ['light', 'dark']) {
  test(`handbook: ${theme} theme, navigation and accessible examples`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: theme });
    await page.goto('/lekton/');
    await page.getByRole('link', { name: 'Get started', exact: true }).click();
    await expect(page.locator('.topics [aria-current]')).toHaveText('Publish your first guide from Git');
    await audit(page);
    await page.getByRole('link', { name: '3. Write the missing policy' }).click();
    await expect(page.locator('.example')).toBeInViewport();
    await page.getByRole('link', { name: 'Documentation', exact: true }).click();
    await expect(page.locator('h1')).toHaveText('Lekton handbook');
    await audit(page);
  });
}

test('handbook search opens a section by keyboard and recovers after failure', async ({ page }) => {
  await page.goto('/lekton/docs/');
  await page.route('**/search.json', route => route.abort(), { times: 1 });
  await page.keyboard.press('Control+k');
  await expect(page.getByRole('status')).toContainText('unavailable');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Search handbook' }).click();
  const field = page.getByRole('searchbox');
  await field.fill('xyz-not-in-the-handbook');
  await expect(page.getByRole('status')).toContainText('No matches');
  await field.fill('missing policy');
  await expect(page.locator('.results a').first()).toContainText('Write the missing policy');
  await field.press('Enter');
  await expect(page).toHaveURL(/publish-from-git\/#3-write-the-missing-policy$/);
  await expect(page.locator('.example')).toBeInViewport();
});

test('copy keeps front matter intact and selects the file if the clipboard is unavailable', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-write', 'clipboard-read']);
  await page.goto('/lekton/docs/publish-from-git/');
  const button = page.locator('.example button');
  await button.click();
  const expected = await page.locator('.example code').last().textContent();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(expected);
  await page.evaluate(() => Object.defineProperty(navigator, 'clipboard', { value: undefined }));
  await button.click();
  await expect(button).toContainText('manual copy');
  expect(await page.evaluate(() => window.getSelection().toString())).toBe(expected);
});

test('narrow handbook works without scripts', async ({ browser, baseURL }) => {
  const context = await browser.newContext({ javaScriptEnabled: false, baseURL, viewport: { width: 320, height: 820 } });
  const page = await context.newPage();
  await page.goto('/lekton/docs/publish-from-git/');
  await page.locator('.compact-outline summary').click();
  await page.getByRole('link', { name: '3. Write the missing policy' }).click();
  await expect(page.locator('.example')).toBeInViewport();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.locator('.compact-topics > summary').click();
  await page.locator('.compact-topics').getByRole('link', { name: 'Run the local demo' }).click();
  await expect(page.locator('h1')).toHaveText('Run the local demo');
  await context.close();
});

test('mobile reference search includes environment names and keeps tables accessible', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 800 });
  await page.goto('/lekton/docs/settings/#search');
  await page.getByRole('button', { name: 'Search handbook' }).click();
  await page.getByRole('searchbox').fill('LKN__FEATURES__DOC_VERSIONING');
  await page.locator('.results a[href$="settings/#features"]').click();
  await expect(page.locator('#features')).toBeInViewport();
  await page.goto('/lekton/docs/api/');
  await audit(page);
});
