import { readFile } from 'node:fs/promises';
import { expect, test } from '@playwright/test';
import { unzipEntries } from './helpers/zip';

for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
  test(`home demo uses the album and upload flow at ${viewport.width}px`, async ({ page }) => {
    await page.setViewportSize(viewport);
    const apiRequests: string[] = [];
    page.on('request', (request) => {
      const { pathname } = new URL(request.url());
      if (/^(?:\/(?:s|share)\/[^/]+)?\/api(?:\/|$)/.test(pathname)) apiRequests.push(pathname);
    });

    await page.goto('./');
    await page.getByRole('link', { name: 'Try the demo' }).click();
    const gallery = page.getByTestId('share-gallery');
    const firstPhoto = gallery.getByTestId('gallery-thumb').first();
    await expect(firstPhoto).toBeVisible();
    await firstPhoto.evaluate((image: HTMLImageElement) => image.decode());
    await expect(page.getByRole('button', { name: 'Select', exact: true })).toBeHidden();
    const tile = gallery.getByTestId('gallery-item').first();
    await page.clock.install();
    await tile.dispatchEvent('touchstart');
    await page.clock.runFor(600);
    await tile.dispatchEvent('touchend');
    await expect(tile).not.toHaveClass(/is-selected/);
    await firstPhoto.click();
    await expect(page.getByTestId('asset-viewer')).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('asset-viewer')).toBeHidden();
    await expect(page).toHaveURL(/#demo$/);

    await page.getByRole('button', { name: 'Password protected' }).click();
    await page.getByLabel('Password', { exact: true }).fill('incorrect');
    await page.getByRole('button', { name: 'Unlock album' }).click();
    await expect(page.getByText('Invalid password', { exact: true })).toBeVisible();
    await page.getByLabel('Password', { exact: true }).fill('lisboa');
    await page.getByRole('button', { name: 'Unlock album' }).click();
    await expect(gallery).toBeVisible();

    await page.getByRole('button', { name: 'Empty album' }).click();
    await expect(page.getByText('No items yet', { exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Add photos' }).click();
    const upload = page.getByTestId('upload-modal');
    await upload.getByRole('button', { name: 'Use a sample photo' }).click();
    await expect(upload.locator('[data-status="uploading"]')).toBeVisible();
    await expect(upload.getByTestId('upload-summary')).toHaveText('1 uploaded');
    await upload.getByRole('button', { name: 'Close', exact: true }).click();
    await expect(page.getByTestId('album-meta')).toContainText('1 item');
    await expect(firstPhoto).toBeVisible();
    await firstPhoto.evaluate((image: HTMLImageElement) => image.decode());
    expect(apiRequests).toEqual([]);
  });
}

test('download mode saves a photo and a ZIP containing the selected photos', async ({ page }) => {
  await page.goto('./');
  await page.getByRole('button', { name: 'View and download' }).click();
  await expect(page.getByRole('button', { name: 'Add photos' })).toBeHidden();
  const tiles = page.getByTestId('gallery-item');
  await tiles.first().click();

  const singleDownload = page.waitForEvent('download');
  await page.getByTestId('asset-viewer').getByRole('button', { name: 'Download', exact: true }).click();
  const photo = await singleDownload;
  expect(photo.suggestedFilename()).toBe('tram.webp');
  const tram = await readFile(new URL('../src/demo/photos/tram.webp', import.meta.url));
  expect((await readFile(await photo.path())).equals(tram)).toBe(true);
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('asset-viewer')).toBeHidden();

  await page.getByRole('button', { name: 'Select', exact: true }).click();
  await tiles.nth(0).click();
  await tiles.nth(1).click();
  const zipDownload = page.waitForEvent('download');
  await page.getByRole('button', { name: 'Download (2)', exact: true }).click();
  const archive = await zipDownload;
  expect(archive.suggestedFilename()).toBe('immich-download.zip');
  const entries = unzipEntries(await readFile(await archive.path()));
  const alfama = await readFile(new URL('../src/demo/photos/alfama.webp', import.meta.url));
  expect([...entries.keys()].sort()).toEqual(['alfama.webp', 'tram.webp']);
  expect(entries.get('tram.webp')?.equals(tram)).toBe(true);
  expect(entries.get('alfama.webp')?.equals(alfama)).toBe(true);
});

test.describe('Homepage language selector', () => {
  test.use({ locale: 'en-US' });

  test('switches language on demand and persists the choice', async ({ page }) => {
    await page.goto('./');
    // Locate by class, not label — the label itself is localized.
    const selector = page.locator('.landing-lang select');
    await expect(selector).toBeVisible();

    // Defaults to the detected (English) locale.
    await expect(page.locator('html')).toHaveAttribute('lang', 'en');
    await expect(page.getByRole('link', { name: 'Quick start' }).first()).toBeVisible();

    // Switch to Spanish → copy updates and <html lang> follows.
    await selector.selectOption('es');
    await expect(page.locator('html')).toHaveAttribute('lang', 'es');
    await expect(page.getByRole('link', { name: 'Inicio rápido' }).first()).toBeVisible();

    // Choice survives a reload (persisted to localStorage).
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('lang', 'es');
    await expect(selector).toHaveValue('es');
  });
});
