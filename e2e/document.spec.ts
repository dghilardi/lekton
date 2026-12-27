import { test, expect } from '@playwright/test';

test.describe('Document viewer', () => {
  test('renders markdown content', async ({ page }) => {
    await page.goto('/docs/getting-started');
    // Document content is streamed via Leptos SSR (Resource + Suspense).
    // Wait directly for the article element rather than networkidle, which can
    // fire before the SSR stream finishes in slow CI environments.
    await expect(page.locator('article h1', { hasText: 'Getting Started' })).toBeVisible({ timeout: 30_000 });
    await expect(page.locator('text=Welcome to')).toBeVisible();
  });

  test('shows tags', async ({ page }) => {
    await page.goto('/docs/getting-started');
    // Tags are part of the SSR-streamed document metadata
    await expect(page.locator('text=guide')).toBeVisible({ timeout: 30_000 });
  });

  test('shows last updated date', async ({ page }) => {
    await page.goto('/docs/getting-started');
    // The document metadata section should show a last updated date
    await expect(page.locator('text=/Last updated/')).toBeVisible({ timeout: 30_000 });
  });

  test('toolbar tooltips do not make the page scroll sideways', async ({ page }) => {
    await page.setViewportSize({ width: 1024, height: 800 });
    await page.goto('/docs/getting-started');
    await expect(page.getByRole('button', { name: 'Copy lekton:// link for AI agents' })).toBeVisible({ timeout: 30_000 });
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(1024);
  });

  test('On This Page follows the reader, down to its last entry', async ({ page, request }) => {
    const steps = Array.from({ length: 40 }, (_, i) => `## Step ${i + 1}\n\n${'Wait for the check to pass. '.repeat(60)}`);
    const ingested = await request.post('/api/v1/ingest', {
      data: {
        service_token: process.env.LKN__AUTH__SERVICE_TOKEN || 'test-token',
        slug: 'e2e-long-page',
        source_path: 'e2e-long-page.md',
        source_id: 'e2e-long-page',
        title: 'Long Page',
        content: `# Long Page\n\n${steps.join('\n\n')}\n\n## Done\n\nThat is all.`,
        access_level: 'public',
        service_owner: 'e2e-tests',
        is_hidden: true,
      },
    });
    expect(ingested.ok(), await ingested.text()).toBeTruthy();
    // Wide enough for the list, too short for all of it.
    await page.setViewportSize({ width: 1400, height: 600 });
    await page.goto('/docs/e2e-long-page');
    const contents = page.getByRole('navigation', { name: 'On this page' });
    const entry = (name: string) => contents.getByRole('link', { name, exact: true });
    await expect(entry('Step 1')).toBeVisible();
    await expect(contents.locator('[aria-current]')).toHaveCount(0);

    await page.getByRole('heading', { name: 'Step 25', exact: true }).evaluate(h => h.scrollIntoView({ behavior: 'instant' }));
    await expect(entry('Step 25')).toHaveAttribute('aria-current', 'location');
    await expect(entry('Step 25')).toBeInViewport();
    await expect(contents.locator('[aria-current]')).toHaveCount(1);

    // The last section is too short to reach the top of the page.
    await contents.hover();
    await page.mouse.wheel(0, 5000);
    await expect(entry('Done')).toBeInViewport();
    await entry('Done').click();
    await expect(entry('Done')).toHaveAttribute('aria-current', 'location');
    await expect(entry('Done')).toBeInViewport();
  });

  test('navigating to document via URL shows content', async ({ page }) => {
    // Navigate directly to a document page (avoids reliance on WASM-rendered navbar links)
    await page.goto('/docs/architecture-overview');
    await expect(page.locator('article h1', { hasText: 'Architecture Overview' })).toBeVisible({ timeout: 30_000 });
  });
});
