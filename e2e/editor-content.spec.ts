import { test, expect, type Page } from '@playwright/test';

const PIXEL = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==';

// Opening a page in the visual editor used to drop whatever TipTap has no
// support for, such as tables, and saving kept only what was left.
test.describe('Editor content', () => {
  let slug: string;

  test.beforeEach(async ({ page }, info) => {
    expect((await page.request.post('/api/auth/login', { data: { username: 'admin', password: 'admin' } })).ok()).toBeTruthy();
    slug = `e2e-content-${Date.now()}-${info.retry}`;
  });

  /** Create a page with this Markdown body, through the editor's own save. */
  async function createPage(page: Page, content: string) {
    await page.goto(`/edit/${slug}`);
    await expect(page.locator('.tiptap')).toBeVisible({ timeout: 30_000 });
    await page.getByLabel('Document Title', { exact: true }).fill(slug);
    await page.getByLabel('Access level', { exact: true }).selectOption('public');
    // Last in the navigation, where other tests look for the seeded pages.
    await page.getByLabel('Order', { exact: true }).fill('99');
    await page.route('**/api/save_doc_content*', route => {
      const form = new URLSearchParams(route.request().postData() ?? '');
      form.set('content', content);
      return route.continue({ postData: form.toString() });
    });
    await save(page, 'Create Page');
    await page.unroute('**/api/save_doc_content*');
    await page.goto(`/edit/${slug}`);
  }

  async function save(page: Page, button = 'Save Document') {
    await page.getByRole('button', { name: button }).click();
    await expect(page.getByText(/saved successfully/)).toBeVisible({ timeout: 30_000 });
  }

  async function uploadImage(page: Page): Promise<{ key: string; url: string }> {
    const file = { name: `${slug}.png`, mimeType: 'image/png', buffer: Buffer.from(PIXEL, 'base64') };
    const response = await page.request.post('/api/v1/editor/upload-asset', { multipart: { file } });
    expect(response.ok()).toBeTruthy();
    return response.json();
  }

  async function findAsset(page: Page, key: string) {
    await page.getByRole('checkbox', { name: 'Show assets' }).check();
    await page.getByLabel('Filter assets').fill(key);
    return page.getByRole('row').filter({ hasText: key });
  }

  test('a page with a table opens as Markdown and is saved whole', async ({ page }) => {
    const image = await uploadImage(page);
    await createPage(page, '# Ports\n\n| Service | Port |\n|---|---|\n| api | 3000 |\n\n- [x] checked\n\n');
    const source = page.getByLabel('Page content (Markdown)');
    await expect(source).toHaveValue(/\| api \| 3000 \|/, { timeout: 30_000 });
    await expect(page.getByText('opens as Markdown source')).toBeVisible();
    await expect(page.getByRole('button', { name: 'Bold', exact: true })).toHaveCount(0);

    await source.fill((await source.inputValue()).replace('3000', '4000'));
    await (await findAsset(page, image.key)).getByRole('button', { name: 'Insert' }).click();
    await expect(source).toHaveValue(new RegExp(`!\\[.*\\]\\(${image.url}\\)$`));
    await save(page);

    await page.goto(`/docs/${slug}`);
    const article = page.locator('article');
    await expect(article.getByRole('cell', { name: '4000' })).toBeVisible({ timeout: 30_000 });
    await expect(article.getByRole('checkbox')).toBeChecked();
    await expect(article.locator(`img[src="${image.url}"]`)).toHaveCount(1);
  });

  test('an unsaved Markdown draft is restored as Markdown', async ({ page }) => {
    await createPage(page, '| a |\n|---|\n| 1 |');
    const source = page.getByLabel('Page content (Markdown)');
    await expect(source).toBeVisible({ timeout: 30_000 });
    await source.fill('| a |\n|---|\n| 2 |');
    page.once('dialog', prompt => prompt.accept());
    await page.reload();
    await page.getByRole('button', { name: 'Restore draft' }).click({ timeout: 30_000 });
    await expect(source).toHaveValue('| a |\n|---|\n| 2 |');
    await expect(source).toBeEnabled();
  });

  test('a page the visual editor can keep stays readable after an edit', async ({ page }) => {
    await createPage(page, '## Setup\n\n```bash\necho "one"\necho "two"\n\n# three\n```\n\n## Check & run\n\nDone.');
    const editor = page.locator('.tiptap');
    await editor.getByText('Done.').click({ timeout: 30_000 });
    await page.keyboard.press('End');
    await page.keyboard.type(' Edited.');
    await save(page);

    await page.goto(`/docs/${slug}`);
    const article = page.locator('article');
    await expect(article.getByText('Done. Edited.')).toBeVisible({ timeout: 30_000 });
    await expect(article.locator('pre')).toContainText('echo "one"\necho "two"\n\n# three');
    await expect(article.getByRole('heading', { level: 2 })).toHaveText(['Setup', 'Check & run']);
    const entry = page.locator('a[href^="#"]', { hasText: 'Check & run' });
    await expect(entry).toHaveAttribute('href', `#${await article.locator('h2').nth(1).getAttribute('id')}`);
  });

  test('changing only the title leaves the body as it was', async ({ page }) => {
    await createPage(page, '```bash\necho one\n\necho two\n```\n\n## After');
    await expect(page.locator('.tiptap')).toBeVisible({ timeout: 30_000 });
    await page.getByLabel('Document Title', { exact: true }).fill('New title');
    await save(page);

    await page.goto(`/docs/${slug}`);
    const article = page.locator('article');
    await expect(article.getByRole('heading', { name: 'After' })).toBeVisible({ timeout: 30_000 });
    await expect(article.locator('pre code')).toHaveText('echo one\n\necho two');
  });

  test('deleting an asset asks first and names the pages that use it', async ({ page }) => {
    const image = await uploadImage(page);
    await createPage(page, `![shot](${image.url})`);
    await expect(page.locator('.tiptap')).toBeVisible({ timeout: 30_000 });
    const row = await findAsset(page, image.key);
    await expect(row.getByRole('link', { name: slug })).toBeVisible();

    await row.getByRole('button', { name: 'Delete' }).click();
    const dialog = page.getByRole('dialog', { name: `Delete “${image.key}”?` });
    await expect(dialog).toContainText(`The page ${slug} uses it`);
    await dialog.getByRole('button', { name: 'Cancel' }).click();
    await expect(dialog).toBeHidden();
    expect((await page.request.get(image.url)).status()).toBe(200);

    await row.getByRole('button', { name: 'Delete' }).click();
    await dialog.getByRole('button', { name: 'Delete' }).click();
    await expect(page.getByText('No assets match the filter.')).toBeVisible();
    expect((await page.request.get(image.url)).status()).toBe(404);
  });
});
