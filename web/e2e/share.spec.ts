import { expect, test } from '@playwright/test';

test.describe('UI Smoke Tests', () => {
  test('home page loads and shows content', async ({ page }) => {
    await page.goto('/');

    await expect(page.locator('body')).toBeVisible();

    await expect(
      page.getByRole('link', { name: 'Immich Public Proxy', exact: true }),
    ).toBeVisible({ timeout: 5000 });
  });

  test('home page has correct structure', async ({ page }) => {
    await page.goto('/');

    await expect(page.locator('#root')).toBeAttached();

    const content = await page.locator('body').textContent();
    expect(content?.length).toBeGreaterThan(10);
  });

  test('handles direct URL navigation', async ({ page }) => {
    await page.goto('/share/test-key');

    expect(page.url()).toContain('/share/test-key');
  });

  test('viewport is configured correctly', async ({ page }) => {
    await page.goto('/');

    const viewport = page.viewportSize();
    expect(viewport?.width).toBeGreaterThan(0);
    expect(viewport?.height).toBeGreaterThan(0);
  });
});
