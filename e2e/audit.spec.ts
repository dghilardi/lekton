import { randomUUID } from 'node:crypto';
import { test, expect } from '@playwright/test';

test('audit log filters a level and opens its full request', async ({ page }) => {
  const login = await page.request.post('/api/auth/login', { data: { username: 'admin', password: 'admin' } });
  expect(login.ok()).toBeTruthy();
  const first = `audit-${randomUUID()}`;
  const second = `audit-${randomUUID()}`;
  const levels = '/api/v1/admin/access-levels';
  const created: string[] = [];
  try {
    for (const name of [first, second]) {
      const create = await page.request.post(levels, {
        data: { name, label: 'Hidden label', description: 'Hidden details' },
      });
      expect(create.status()).toBe(201);
      created.push(name);
    }

    await page.goto('/admin/audit');
    await expect(page.getByRole('navigation', { name: 'Audit pages' })).toBeVisible({ timeout: 30_000 });
    const types = page.getByRole('group', { name: 'Activity type' });
    await types.getByRole('button', { name: 'Access levels' }).click();
    const rows = page.getByRole('list', { name: 'Audit events' }).locator(':scope > li');
    const proposal = rows.filter({ hasText: 'Requested' });
    const search = async (name: string) => {
      await page.getByLabel('Level name').fill(name);
      await page.locator('main form').getByRole('button', { name: 'Search', exact: true }).click();
      await expect(rows).toHaveCount(2);
      await expect(proposal).toContainText(name);
    };
    await search(first);
    await proposal.getByText('Review proposed changes').click();
    await expect(proposal.getByText('Level absent')).toBeVisible();
    await expect(proposal.getByText('No inherited levels')).toBeVisible();
    await expect(proposal).not.toContainText('Hidden details');

    // A different event can occupy the same row after filtering.
    await search(second);
    await expect(proposal.locator('details')).toHaveJSProperty('open', false);
    const request = proposal.getByRole('button', { name: /^Request / });
    const id = (await request.innerText()).replace(/^Request /, '');
    await request.click();
    await expect(types.getByRole('button', { name: 'All activity' })).toHaveAttribute('aria-pressed', 'true');
    await expect(page.getByLabel('Request ID')).toHaveValue(id);
    await expect(rows.filter({ hasText: id })).toHaveCount(2);
    await expect(rows.filter({ hasText: 'Applied' })).toHaveCount(1);
    await page.getByRole('button', { name: 'Reset', exact: true }).click();
    await expect(page.getByLabel('Request ID')).toHaveValue('');
  } finally {
    for (const name of created) await page.request.delete(`${levels}/${name}`);
  }
});
