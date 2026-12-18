import { randomUUID } from 'node:crypto';
import { test, expect } from '@playwright/test';

test('audit log filters a level and opens its full request', async ({ page }) => {
  const login = await page.request.post('/api/auth/login', { data: { username: 'admin', password: 'admin' } });
  expect(login.ok()).toBeTruthy();
  const name = `audit-${randomUUID()}`;
  const levels = '/api/v1/admin/access-levels';
  const create = await page.request.post(levels, {
    data: { name, label: 'Hidden label', description: 'Hidden details' },
  });
  expect(create.status()).toBe(201);

  try {
    await page.goto('/admin/audit');
    await expect(page.getByRole('navigation', { name: 'Audit pages' })).toBeVisible({ timeout: 30_000 });
    const types = page.getByRole('group', { name: 'Activity type' });
    await types.getByRole('button', { name: 'Access levels' }).click();
    await page.getByLabel('Level name').fill(name);
    await page.locator('main form').getByRole('button', { name: 'Search', exact: true }).click();
    const rows = page.getByRole('list', { name: 'Audit events' }).locator(':scope > li');
    await expect(rows).toHaveCount(2);
    const proposal = rows.filter({ hasText: 'Requested' });
    await expect(proposal).toContainText(name);
    await proposal.getByText('Review proposed changes').click();
    await expect(proposal).toContainText('Level absent');
    await expect(proposal).toContainText('No inherited levels');
    await expect(proposal).not.toContainText('Hidden details');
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
    await page.request.delete(`${levels}/${name}`);
  }
});
