import { expect, test, type Download } from '@playwright/test';
import { isIntegrationE2E, requireEnv } from './helpers/env';
import { openShareByKey } from './helpers/share';

test.describe('Downloads under hotlink protection', () => {
  test.skip(!isIntegrationE2E(), 'Requires E2E_EXTERNAL_BASE_URL');
  test.skip(process.env.E2E_HOTLINK_PROTECTION !== 'true', 'Requires hotlink protection enabled');

  const shareKey = () => requireEnv('DEFAULT_SHARE_KEY');

  test('direct navigation to an asset is blocked (protection is active)', async ({ request }) => {
    const res = await request.get(`/share/${shareKey()}/api/assets/${requireEnv('FIRST_ASSET_ID')}/original`, {
      headers: { 'Sec-Fetch-Dest': 'document', 'Sec-Fetch-Site': 'same-origin', 'Sec-Fetch-Mode': 'navigate' },
    });
    expect(res.status(), 'hotlink protection must reject direct navigation').toBe(403);
  });

  test('viewer, single-selection, and multi-select ZIP all download via the app', async ({ page }) => {
    await page.setViewportSize({ width: 1280, height: 900 });
    await openShareByKey(page, shareKey());

    const expectDownload = async (trigger: () => Promise<void>): Promise<Download> => {
      const promise = page.waitForEvent('download', { timeout: 30_000 });
      await trigger();
      return promise;
    };

    await page.locator('[data-testid="gallery-item"][data-asset-type="IMAGE"]').first().click();
    await expect(page.getByTestId('asset-viewer')).toBeVisible();
    const viewerDl = await expectDownload(() =>
      page.locator('[data-testid="asset-viewer"] [aria-label="Download"]').click()
    );
    expect(viewerDl.url()).toMatch(/\/original$/);
    expect((await (await import('node:fs/promises')).stat(await viewerDl.path())).size).toBeGreaterThan(26);
    await page.keyboard.press('Escape');

    await page.getByRole('button', { name: 'Select' }).click();
    await page.locator('[data-testid="gallery-item"]').nth(0).click();
    const singleDl = await expectDownload(() => page.getByRole('button', { name: 'Download (1)' }).click());
    expect((await (await import('node:fs/promises')).stat(await singleDl.path())).size).toBeGreaterThan(26);

    await page.locator('[data-testid="gallery-item"]').nth(1).click();
    const zipDl = await expectDownload(() => page.getByRole('button', { name: 'Download (2)' }).click());
    expect(zipDl.url()).toMatch(/\/download\/jobs\/[^/]+\/file$/);
    expect(zipDl.suggestedFilename().toLowerCase()).toContain('.zip');
    expect((await (await import('node:fs/promises')).stat(await zipDl.path())).size).toBeGreaterThan(26);
    const retry = await expectDownload(() => page.getByRole('link', { name: 'Download ZIP again' }).click());
    expect(retry.url()).toBe(zipDl.url());
    expect(await retry.failure()).toBeNull();
  });
});
