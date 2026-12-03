import { expect, test } from '@playwright/test';

for (const status of [401, 404]) {
  test(`an open gallery stays usable during a check and closes on ${status}`, async ({ page }) => {
    const base = '/s/access-test/api';
    const photo = { id: 'one-photo', type: 'IMAGE', originalFileName: 'holiday.jpg', fileCreatedAt: '2025-01-01', localDateTime: '2025-01-01' };
    await page.route(`**${base}/assets/one-photo`, route => route.fulfill({ json: photo }));
    await page.route(`**${base}/assets/one-photo/thumbnail.*`, route => route.fulfill({
      contentType: 'image/gif',
      body: Buffer.from('R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7', 'base64'),
    }));
    const link = { id: 'one-share', type: 'ALBUM', album: { id: 'album', albumName: 'Family', assets: [photo] }, expiresAt: null };
    await page.route(`**${base}/shared-links/me`, route => route.fulfill({ json: link }));
    let checks = 0;
    let deny!: () => void;
    const pending = new Promise<void>(resolve => { deny = resolve; });
    await page.route(`**${base}/shared-links/me?accessOnly=1`, async route => {
      checks++;
      if (checks === 1) {
        if (status === 401) {
          await route.fulfill({ status: 503, body: 'temporarily unavailable' });
        } else {
          await route.fulfill({ json: { id: 'another-share', expiresAt: false } });
        }
        return;
      }
      await pending;
      await route.fulfill({ status, json: { passwordRequired: status === 401 } });
    });
    await page.clock.install();
    await page.goto('/s/access-test');
    const gallery = page.getByTestId('share-gallery');
    await expect(gallery).toBeVisible();
    const firstCheck = page.waitForResponse(r => r.url().includes('accessOnly=1'));
    await page.clock.fastForward(300_001);
    await firstCheck;
    await expect(gallery).toBeVisible();
    await page.clock.fastForward(15_001);
    await expect.poll(() => checks).toBe(2);
    await expect(gallery).toBeVisible();
    await gallery.getByTestId('gallery-thumb').first().click();
    await expect(page.getByTestId('asset-viewer')).toBeVisible();
    deny();
    await expect(page.getByTestId('asset-viewer')).toBeHidden();
    await expect(gallery).toBeHidden();
    if (status === 401) {
      await expect(page.getByLabel('Password', { exact: true })).toBeVisible();
    } else {
      await expect(page.getByText('This album is no longer available to you.')).toBeVisible();
    }
  });
}
