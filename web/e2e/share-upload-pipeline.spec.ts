import { expect, test, type Page } from '@playwright/test';
import { randomBytes } from 'node:crypto';
import { shareApiPath } from './helpers/api';
import { isIntegrationE2E, seed } from './helpers/env';
import { openShareByKey } from './helpers/share';
import { getUploadFixture } from './helpers/uploadFixtures';

interface TestUploadFile {
  name: string;
  mimeType: string;
  buffer: Buffer;
}

function uniquePngFile(name: string, padBytes = 16): TestUploadFile {
  const fixture = getUploadFixture('long', 'png');
  return {
    name,
    mimeType: fixture.mimeType,
    buffer: Buffer.concat([fixture.buffer, randomBytes(padBytes)]),
  };
}

async function openUploadModal(page: Page, shareKey: string) {
  await openShareByKey(page, shareKey);
  await page.getByRole('button', { name: 'Add photos' }).first().click();
  await expect(page.locator('.sheet')).toBeVisible();
}

const tiles = (page: Page) => page.getByTestId('upload-tile');
const tilesWithStatus = (page: Page, status: string) =>
  page.locator(`[data-testid="upload-tile"][data-status="${status}"]`);

test.describe('Upload pipeline', () => {
  test.skip(!isIntegrationE2E(), 'Requires E2E_EXTERNAL_BASE_URL');

  test('multi-file happy path shows optimistic tiles before completion', async ({ page }) => {
    const shareKey = seed.overrideOnKey();
    test.skip(!shareKey, 'OVERRIDE_ON_SHARE_KEY required');

    await page.route('**/api/assets', async (route) => {
      if (route.request().method() !== 'POST') return route.fallback();
      await new Promise((resolve) => setTimeout(resolve, 500));
      return route.fallback();
    });

    await openUploadModal(page, shareKey);
    const files = [1, 2, 3, 4].map((i) => uniquePngFile(`happy-${i}.png`));
    await page.locator('input[type="file"]').setInputFiles(files);

    await expect(tiles(page)).toHaveCount(4, { timeout: 2_000 });
    await expect(page.getByTestId('upload-aggregate')).toBeVisible();
    expect(await tilesWithStatus(page, 'done').count()).toBe(0);

    await expect(page.getByText('Clear completed (4)')).toBeVisible({ timeout: 60_000 });
    await expect(tilesWithStatus(page, 'done')).toHaveCount(4);
    await expect(page.getByTestId('upload-summary')).toHaveText('4 uploaded');
  });

  test('Immich reports duplicates after receiving the selected files', async ({ page }) => {
    const shareKey = seed.overrideOnKey();
    test.skip(!shareKey, 'OVERRIDE_ON_SHARE_KEY required');

    const files = [1, 2, 3].map((i) => uniquePngFile(`dup-${i}.png`, 64 * 1024));
    const uploadReplies: number[] = [];
    page.on('response', (response) => {
      if (response.request().method() === 'POST' && /\/api\/assets$/.test(response.url())) {
        uploadReplies.push(response.status());
      }
    });

    await openUploadModal(page, shareKey);
    const fileInput = page.locator('input[type="file"]');
    await fileInput.setInputFiles(files);
    await expect(tilesWithStatus(page, 'done')).toHaveCount(3, { timeout: 60_000 });
    expect(uploadReplies).toEqual([201, 201, 201]);

    await page.getByText('Clear completed (3)').click();
    await fileInput.setInputFiles(files);
    await expect(tilesWithStatus(page, 'duplicate')).toHaveCount(3, { timeout: 60_000 });
    await expect(page.getByText('Duplicate file').first()).toBeVisible();
    await expect(page.getByTestId('upload-summary')).toHaveText('3 duplicates');
    expect(uploadReplies).toEqual([201, 201, 201, 200, 200, 200]);
  });

  test('offline pauses the queue without failures; online resumes it', async ({
    page,
    context,
  }) => {
    const shareKey = seed.overrideOnKey();
    test.skip(!shareKey, 'OVERRIDE_ON_SHARE_KEY required');

    await page.addInitScript(() => {
      window.localStorage.setItem('ipp:upload-retry-delays-ms', '300,300');
    });

    const held: Array<() => void> = [];
    let heldCount = 0;
    await page.route('**/api/assets', async (route) => {
      if (route.request().method() !== 'POST') return route.fallback();
      if (heldCount < 2) {
        heldCount += 1;
        await new Promise<void>((resolve) => held.push(resolve));
        return route.abort('failed').catch(() => {});
      }
      return route.fallback();
    });

    await openUploadModal(page, shareKey);
    await page
      .locator('input[type="file"]')
      .setInputFiles([uniquePngFile('offline-1.png'), uniquePngFile('offline-2.png')]);

    await expect
      .poll(() => heldCount, { message: 'both uploads should be in flight' })
      .toBe(2);

    await context.setOffline(true);
    await expect(page.getByTestId('upload-offline')).toBeVisible({ timeout: 5_000 });
    for (const release of held) release();
    await page.waitForTimeout(1_500);
    await expect(tilesWithStatus(page, 'failed')).toHaveCount(0);
    await expect(page.getByTestId('upload-retry-failed')).toHaveCount(0);

    await context.setOffline(false);
    await expect(page.getByTestId('upload-offline')).toHaveCount(0);
    await expect(page.getByText('Clear completed (2)')).toBeVisible({ timeout: 60_000 });
    await expect(page.getByTestId('upload-summary')).toHaveText('2 uploaded');
  });

  test('mixed PNG/JPEG/HEIC batch uploads; undecodable HEIC gets a placeholder tile', async ({
    page,
  }) => {
    const shareKey = seed.overrideOnKey();
    test.skip(!shareKey, 'OVERRIDE_ON_SHARE_KEY required');

    const png = uniquePngFile('mixed.png');
    const jpgFixture = getUploadFixture('long', 'jpg');
    const heicFixture = getUploadFixture('long', 'heic');
    const jpg = {
      name: 'mixed.jpg',
      mimeType: jpgFixture.mimeType,
      buffer: Buffer.concat([jpgFixture.buffer, randomBytes(16)]),
    };
    const heic = {
      name: 'mixed.heic',
      mimeType: heicFixture.mimeType,
      buffer: Buffer.concat([heicFixture.buffer, randomBytes(16)]),
    };

    await openUploadModal(page, shareKey);
    await page.locator('input[type="file"]').setInputFiles([png, jpg, heic]);

    await expect(tiles(page)).toHaveCount(3, { timeout: 2_000 });
    await expect(
      page.locator('[data-name="mixed.heic"] [data-testid="upload-tile-fallback"]')
    ).toBeVisible({ timeout: 10_000 });
    await expect(
      page.locator('[data-name="mixed.png"] img.up-tile-thumb')
    ).toBeVisible();

    await expect(page.getByText('Clear completed (3)')).toBeVisible({ timeout: 60_000 });
    await expect(page.getByTestId('upload-summary')).toHaveText('3 uploaded');
  });

  test('the retired pre-upload check returns 404', async ({ request }) => {
    const shareKey = seed.overrideOnKey();
    test.skip(!shareKey, 'OVERRIDE_ON_SHARE_KEY required');
    const path = shareApiPath({ prefix: 'share', identifier: shareKey }, '/upload-check');
    const response = await request.post(path, { data: { files: [] } });
    expect(response.status()).toBe(404);
  });
});
