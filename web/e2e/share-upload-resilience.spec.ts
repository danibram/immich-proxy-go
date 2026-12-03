import { expect, test, type Page, type Route } from '@playwright/test';
import { randomBytes } from 'node:crypto';
import { isIntegrationE2E, seed } from './helpers/env';
import { openShareByKey } from './helpers/share';
import { getUploadFixture } from './helpers/uploadFixtures';

const STALL_MS = 1_500;
const RETRY_DELAYS_MS = '2000,2000';

function uniquePngFile(name: string) {
  const fixture = getUploadFixture('long', 'png');
  return {
    name,
    mimeType: fixture.mimeType,
    buffer: Buffer.concat([fixture.buffer, randomBytes(16)]),
  };
}

async function openUploadModal(page: Page, shareKey: string) {
  await openShareByKey(page, shareKey);
  await page.getByRole('button', { name: 'Add photos' }).first().click();
  await expect(page.locator('.sheet')).toBeVisible();
}

test.describe('Upload resilience', () => {
  test.skip(!isIntegrationE2E(), 'Requires E2E_EXTERNAL_BASE_URL');

  test.beforeEach(async ({ page }) => {
    await page.addInitScript(
      ({ stallMs, retryDelays }) => {
        window.localStorage.setItem('ipp:upload-stall-ms', String(stallMs));
        window.localStorage.setItem('ipp:upload-retry-delays-ms', retryDelays);
      },
      { stallMs: STALL_MS, retryDelays: RETRY_DELAYS_MS }
    );
  });

  test('watchdog aborts a stalled upload, the retry succeeds and the queue proceeds', async ({
    page,
  }) => {
    const shareKey = seed.overrideOnKey();
    test.skip(!shareKey, 'OVERRIDE_ON_SHARE_KEY required');

    let uploadPosts = 0;
    const stalledRoutes: Route[] = [];
    await page.route('**/api/assets', async (route) => {
      if (route.request().method() !== 'POST') return route.fallback();
      uploadPosts += 1;
      if (uploadPosts === 1) {
        stalledRoutes.push(route);
        return;
      }
      return route.fallback();
    });

    await openUploadModal(page, shareKey);
    await page
      .locator('input[type="file"]')
      .setInputFiles([uniquePngFile('stall-first.png'), uniquePngFile('stall-second.png')]);

    await expect(page.getByTestId('upload-retrying')).toBeVisible({ timeout: 20_000 });
    await expect(page.getByTestId('upload-retrying')).toHaveText('Retrying (2/3)…');

    await expect(page.getByText('Clear completed (2)')).toBeVisible({ timeout: 30_000 });
    expect(uploadPosts).toBe(3);
    await expect(page.getByTestId('upload-retry-failed')).toHaveCount(0);

    for (const route of stalledRoutes) {
      await route.abort('failed').catch(() => {});
    }
  });

  test('a permanent 413 fails fast, the next file still uploads, and retry-failed re-attempts', async ({
    page,
  }) => {
    const shareKey = seed.overrideOnKey();
    test.skip(!shareKey, 'OVERRIDE_ON_SHARE_KEY required');

    let uploadPosts = 0;
    await page.route('**/api/assets', async (route) => {
      if (route.request().method() !== 'POST') return route.fallback();
      uploadPosts += 1;
      if (uploadPosts === 1) {
        return route.fulfill({ status: 413, body: 'File too large. Maximum size is 100 MB' });
      }
      return route.fallback();
    });

    await openUploadModal(page, shareKey);
    await page
      .locator('input[type="file"]')
      .setInputFiles([uniquePngFile('too-big.png'), uniquePngFile('fine.png')]);

    await expect(page.getByText('Too large', { exact: true })).toBeVisible({ timeout: 20_000 });
    await expect(page.getByText(/File too large\. Maximum size/)).toHaveCount(0);
    await expect(page.getByText('Clear completed (1)')).toBeVisible({ timeout: 30_000 });
    expect(uploadPosts).toBe(2);

    const retryButton = page.getByTestId('upload-retry-failed');
    await expect(retryButton).toHaveText(/Retry failed \(1\)/);
    await retryButton.click();

    await expect(page.getByText('Clear completed (2)')).toBeVisible({ timeout: 30_000 });
    await expect(page.getByTestId('upload-retry-failed')).toHaveCount(0);
    expect(uploadPosts).toBe(3);
  });
});
