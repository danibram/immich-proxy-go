import { expect, test, type Page } from '@playwright/test';

const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64'
);

const assets = Array.from({ length: 16 }, (_, index) => ({
  id: `${index + 1}`.repeat(8) + '-1111-4111-8111-111111111111',
  type: 'IMAGE',
  originalFileName: `disney-${index + 1}.jpg`,
  ratio: [1.5, 0.75, 1, 1.8][index % 4],
  fileCreatedAt: `2026-07-${String(11 - (index % 2)).padStart(2, '0')}T10:00:00Z`,
  localDateTime: `2026-07-${String(11 - (index % 2)).padStart(2, '0')}T10:00:00Z`,
}));

async function mockAlbum(page: Page, { allowUpload = true } = {}) {
  await page.route('**/share/demo/api/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/shared-links/me')) {
      await route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'share-id',
          key: 'demo',
          type: 'ALBUM',
          allowDownload: true,
          allowUpload,
          showMetadata: false,
          downloadQuality: 'original',
          zoomQuality: 'preview',
          album: {
            id: 'album-id',
            albumName: 'Disney Paris',
            assetCount: assets.length,
            assets,
          },
          assets: [],
        }),
      });
      return;
    }

    if (url.pathname.includes('/thumbnail.')) {
      await route.fulfill({ contentType: 'image/png', body: png });
      return;
    }

    await route.fulfill({ status: 404 });
  });
}

test('keeps older months in the timeline and selection after an upload refresh', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 680 });
  const monthAssets = (count: number, month: number) => Array.from({ length: count }, (_, index) => ({
    ...assets[index % assets.length],
    id: `${month}${String(index).padStart(6, '0')}-1111-4111-8111-111111111111`,
    fileCreatedAt: `2026-0${month}-01T10:00:00Z`,
    localDateTime: `2026-0${month}-01T10:00:00Z`,
  }));
  const july = monthAssets(48, 7);
  const pages = new Map([
    ['2026-06-01', [july[0], ...monthAssets(30, 6)]],
    ['2026-05-01', [...monthAssets(2, 5), ...monthAssets(2, 5)]],
  ]);
  const requested: string[] = [];
  let uploaded = false;
  await page.route('**/share/demo/api/assets', route => {
    uploaded = true;
    pages.set('2026-06-01', monthAssets(31, 6));
    return route.fulfill({ json: { id: 'uploaded', status: 'created' } });
  });
  await page.route('**/share/demo/api/**', async route => {
    if (route.request().method() === 'POST') return route.fallback();
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/shared-links/me')) {
      const month = url.searchParams.get('month');
      if (month) {
        requested.push(month);
        await route.fulfill({ json: { linkId: 'share-id', albumId: 'album-id', assets: pages.get(month) } });
      } else {
        expect(route.request().headers()['x-ipp-timeline']).toBe('monthly');
        await route.fulfill({ json: {
          id: 'share-id', type: 'ALBUM', allowDownload: true, allowUpload: true, expiresAt: null,
          remainingMonths: [...pages.keys()],
          album: { id: 'album-id', albumName: 'Paged album', assetCount: uploaded ? 81 : 80, assets: july },
        } });
      }
      return;
    }
    await route.fulfill({ contentType: 'image/png', body: png });
  });

  await page.goto('/share/demo');
  await expect(page.getByTestId('album-meta')).toContainText('80 items');
  expect(requested).toEqual([]);

  await page.locator('.album-scroll').evaluate(element => element.scrollTo({ top: element.scrollHeight }));
  await expect.poll(() => requested).toEqual(['2026-06-01']);
  await expect(page.getByTestId('virtual-timeline').locator('[data-group-date="2026-06-01"]')).toBeAttached();
  await expect(page.getByTestId('album-meta')).toContainText('Jun 2026');

  const [picker] = await Promise.all([
    page.waitForEvent('filechooser'),
    page.getByRole('button', { name: 'Add photos' }).click(),
  ]);
  await picker.setFiles({ name: 'new.png', mimeType: 'image/png', buffer: png });
  await expect(page.getByTestId('album-meta')).toContainText('81 items');
  await expect(page.getByTestId('album-meta')).toContainText('Jun 2026');
  await page.getByTestId('upload-modal').getByRole('button', { name: 'Close', exact: true }).click();
  await page.getByRole('button', { name: 'Select', exact: true }).click();
  await page.getByRole('button', { name: 'Select all', exact: true }).click();
  await expect(page.getByText('81 selected', { exact: true })).toBeVisible();
  expect(requested).toEqual(['2026-06-01', '2026-06-01', '2026-05-01']);
});

test('mobile header keeps album context and exposes photo-first actions', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await mockAlbum(page);
  await page.goto('/share/demo');

  await expect(page.getByRole('heading', { name: 'Disney Paris' })).toBeVisible();
  await expect(page.getByTestId('album-meta')).toContainText('16 items');
  await expect(page.getByTestId('album-meta')).toContainText('Jul 2026');
  await expect(page.getByRole('button', { name: 'Select' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Add photos' })).toBeVisible();
  await expect(page.locator('.fab')).toHaveCount(0);

  await expect(page.getByLabel('More actions')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Download all' })).toHaveCount(0);

  await page.locator('.album-scroll').evaluate((element) => element.scrollTo({ top: 80 }));
  await expect(page.locator('.topbar')).toHaveAttribute('data-collapsed', '1');
  await expect(page.getByRole('button', { name: 'Select' })).toHaveCount(1);
});

test('the mobile header animates between expanded and compact sizes as the album scrolls', async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await mockAlbum(page);
  await page.goto('/share/demo');

  const stage = page.locator('.topbar-stage');
  const title = page.getByTestId('album-title');
  const upload = page.getByRole('button', { name: 'Add photos' });
  await expect(stage).toHaveCSS('height', '76px');
  await expect(title).toHaveCSS('font-size', '30px');

  const heightDuringScroll = (top: number) =>
    stage.evaluate((el, top) => {
      const scroller = el.closest('.album-scroll');
      if (!scroller) throw new Error('Missing album scroll container');
      return new Promise<number>((resolve, reject) => {
        const measure = (event: Event) => {
          if (!(event instanceof TransitionEvent) || event.target !== el || event.propertyName !== 'height') return;
          el.removeEventListener('transitionrun', measure);
          const heightTransition = el.getAnimations().find(
            (animation) =>
              animation instanceof CSSTransition && animation.transitionProperty === 'height'
          );
          if (!heightTransition) {
            reject(new Error('Missing header height transition'));
            return;
          }
          heightTransition.pause();
          heightTransition.currentTime = 100;
          const height = Number.parseFloat(getComputedStyle(el).height);
          heightTransition.finish();
          resolve(height);
        };
        el.addEventListener('transitionrun', measure);
        scroller.scrollTo({ top });
      });
    }, top);

  const collapsingHeight = await heightDuringScroll(80);
  expect(collapsingHeight).toBeGreaterThan(52);
  expect(collapsingHeight).toBeLessThan(76);
  await expect(stage).toHaveCSS('height', '52px');
  await expect(title).toHaveCSS('font-size', '14.5px');
  const [picker] = await Promise.all([
    page.waitForEvent('filechooser'),
    upload.click(),
  ]);
  const modal = page.getByTestId('upload-modal');
  await expect(modal).toBeVisible();
  await picker.element().dispatchEvent('cancel', { bubbles: true });
  await modal.getByRole('button', { name: 'Close' }).click();

  const expandingHeight = await heightDuringScroll(0);
  expect(expandingHeight).toBeGreaterThan(52);
  expect(expandingHeight).toBeLessThan(76);
  await expect(stage).toHaveCSS('height', '76px');
  await expect(title).toHaveCSS('font-size', '30px');
  await expect(upload).toBeVisible();
});

test('mobile album actions receive taps through the sticky header', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await mockAlbum(page);
  await page.goto('/share/demo');

  const addButton = page.getByRole('button', { name: 'Add photos' });
  await expect(addButton).toBeVisible();
  const receives = await addButton.evaluate((el) => {
    const r = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2));
  });
  expect(receives).toBe(true);
  await addButton.click();
  await expect(page.getByTestId('upload-modal')).toBeVisible();
});

test('mobile upload sheet slides in, gives the dropzone the available space and shows picker wait', async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await mockAlbum(page);
  await page.goto('/share/demo');
  const [picker] = await Promise.all([
    page.waitForEvent('filechooser'),
    page.getByRole('button', { name: 'Add photos' }).click(),
  ]);

  const modal = page.getByTestId('upload-modal');
  const sheet = modal.locator('.sheet');
  const album = page.locator('.album-scroll');
  await expect(sheet).toHaveCSS('animation-name', 'upload-sheet-in');
  const sheetHeight = await sheet.evaluate((el) => el.clientHeight / window.innerHeight);
  expect(sheetHeight).toBeGreaterThanOrEqual(0.9);
  await expect(album).toHaveCSS('transform', 'matrix(0.94, 0, 0, 0.94, 0, 0)');
  const waiting = modal.getByText('Waiting for files from the picker…', { exact: true });
  await expect(waiting).toBeInViewport();
  await picker.element().dispatchEvent('cancel', { bubbles: true });
  await expect(waiting).toHaveCount(0);

  const dropzoneBottomGap = await sheet.evaluate((el) => {
    const dropzone = el.querySelector('.dropzone');
    if (!dropzone) throw new Error('Missing upload dropzone');
    return el.getBoundingClientRect().bottom - dropzone.getBoundingClientRect().bottom;
  });
  expect(dropzoneBottomGap).toBeCloseTo(18);

  await modal.getByRole('button', { name: 'Close' }).click();
  await expect(album).toHaveCSS('transform', 'none');
});

test('desktop header stays compact; downloads flow through selection', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mockAlbum(page);
  await page.goto('/share/demo');

  const header = page.locator('.topbar');
  await expect(header).toHaveCSS('height', '56px');
  await expect(page.getByTestId('album-title')).toHaveText('Disney Paris');
  await expect(page.getByRole('button', { name: 'Select' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Add photos' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Download all' })).toHaveCount(0);
  await expect(page.getByLabel('More actions')).toHaveCount(0);

  await page.getByRole('button', { name: 'Select' }).click();
  await page.getByRole('button', { name: 'Select all', exact: true }).click();
  await expect(page.getByRole('button', { name: /Download \(16\)/ })).toBeVisible();
});

test('the mobile header flips around its horizontal axis and back without shifting the gallery', async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  await mockAlbum(page);
  await page.goto('/share/demo');
  await expect(page.getByRole('heading', { name: 'Disney Paris' })).toBeVisible();

  const gallery = page.getByTestId('share-gallery');
  const galleryTop = await gallery.evaluate((el) => el.getBoundingClientRect().top);
  const tile = gallery.getByTestId('gallery-item').first();
  const cube = page.locator('.topbar-cube');
  const selectionFace = cube.locator('.topbar-face--selection');
  const albumFace = cube.locator('.topbar-face--album');
  const select = page.getByRole('button', { name: 'Select', exact: true });
  const cancel = page.getByRole('button', { name: 'Cancel' });
  const rotation = () => cube.evaluate((el) => {
    const matrix = new DOMMatrixReadOnly(getComputedStyle(el).transform);
    return Math.atan2(matrix.m23, matrix.m22) * 180 / Math.PI;
  });

  await expect(albumFace).toHaveAttribute('aria-hidden', 'false');
  await expect(selectionFace).toHaveAttribute('inert', '');
  await select.click();
  await expect(cube).toHaveCSS('transition-property', 'transform');
  await expect.poll(rotation).toBeCloseTo(90);
  await expect(tile.locator('.thumb-mark')).toHaveCSS('animation-name', 'selection-mark-in');
  await expect(albumFace).toHaveAttribute('inert', '');
  await expect(select).toHaveCount(0);
  expect(await gallery.evaluate((el) => el.getBoundingClientRect().top)).toBeCloseTo(galleryTop);
  await tile.click();
  await expect(selectionFace).toContainText('1 selected');
  await cancel.click();
  await expect.poll(rotation).toBeCloseTo(0);
  await expect(selectionFace).toHaveAttribute('inert', '');
  await expect(albumFace).toHaveAttribute('aria-hidden', 'false');
  await expect(tile.locator('.thumb-mark')).toHaveCount(0);
  expect(await gallery.evaluate((el) => el.getBoundingClientRect().top)).toBeCloseTo(galleryTop);

  await page.emulateMedia({ reducedMotion: 'reduce' });
  await select.click();
  await expect(cube).toHaveCSS('transform', 'none');
  await expect(cube).toHaveCSS('transition-duration', '0s');
  await expect(tile.locator('.thumb-mark')).toHaveCSS('animation-name', 'none');
});

test('desktop Add photos opens the picker and upload sheet in one click', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await mockAlbum(page);
  await page.goto('/share/demo');

  await Promise.all([
    page.waitForEvent('filechooser'),
    page.getByRole('button', { name: 'Add photos' }).click(),
  ]);
  await expect(page.getByTestId('upload-modal')).toBeVisible();
  await expect(page.getByRole('heading', { name: /upload/i })).toBeVisible();
});

test('dropping on the album starts uploading and accepts more files in the same sheet', async ({
  page,
}) => {
  await mockAlbum(page);
  const uploadRequests: Array<() => void> = [];
  await page.route('**/share/demo/api/assets', async (route) => {
    await new Promise<void>((resolve) => uploadRequests.push(resolve));
    await route.fulfill({ json: { id: 'uploaded', status: 'created' } });
  });
  await page.goto('/share/demo');

  const mediaTransfer = (name: string) =>
    page.evaluateHandle(({ bytes, name }) => {
      const transfer = new DataTransfer();
      transfer.items.add(new File([Uint8Array.from(bytes)], name, { type: 'image/png' }));
      return transfer;
    }, { bytes: [...png], name });

  const tile = page.getByTestId('gallery-item').first();
  const overlay = page.getByTestId('upload-drop-overlay');
  const modal = page.getByTestId('upload-modal');
  const photo = await mediaTransfer('first.png');
  try {
    await tile.dispatchEvent('dragenter', { dataTransfer: photo });
    await expect(overlay).toHaveText(/Drop to upload to this album/);
    await expect(modal).toHaveCount(0);
    await tile.dispatchEvent('dragleave', { dataTransfer: photo });
    await expect(overlay).toHaveCount(0);
    await tile.dispatchEvent('dragenter', { dataTransfer: photo });
    await tile.dispatchEvent('drop', { dataTransfer: photo });
    await expect(overlay).toHaveCount(0);
    await expect(modal.getByTestId('upload-count')).toHaveText('0 of 1');
    await expect(modal.locator('.dropzone')).toHaveCount(0);
    await expect.poll(() => uploadRequests.length).toBe(1);

    const more = await mediaTransfer('second.png');
    await modal.locator('.sheet').dispatchEvent('dragenter', { dataTransfer: more });
    await expect(overlay).toBeVisible();
    await modal.locator('.sheet').dispatchEvent('drop', { dataTransfer: more });
    await expect(modal.getByTestId('upload-tile')).toHaveCount(2);
    await expect(overlay).toHaveCount(0);

    const [picker] = await Promise.all([
      page.waitForEvent('filechooser'),
      modal.getByRole('button', { name: 'Add more' }).click(),
    ]);
    await expect(modal.getByTestId('upload-tile')).toHaveCount(2);
    await picker.setFiles({ name: 'third.png', mimeType: 'image/png', buffer: png });
    await expect(modal.getByTestId('upload-tile')).toHaveCount(3);
    await expect.poll(() => uploadRequests.length).toBe(3);
  } finally {
    for (const release of uploadRequests) release();
  }
  await expect(modal.getByTestId('upload-summary')).toHaveText('3 uploaded');
});

test('a read-only album ignores file drops', async ({ page }) => {
  await mockAlbum(page, { allowUpload: false });
  await page.goto('/share/demo');
  const photo = await page.evaluateHandle(() => {
    const transfer = new DataTransfer();
    transfer.items.add(new File(['file'], 'photo.jpg', { type: 'image/jpeg' }));
    return transfer;
  });
  const gallery = page.getByTestId('share-gallery');
  await gallery.dispatchEvent('dragenter', { dataTransfer: photo });
  await expect(page.getByTestId('upload-drop-overlay')).toHaveCount(0);
  await gallery.dispatchEvent('drop', { dataTransfer: photo });
  await expect(page.getByTestId('upload-modal')).toHaveCount(0);
});

test('hands originals and ZIP files to the browser and allows a second ZIP download', async ({ page }) => {
  await mockAlbum(page);
  await page.route('**/api/assets/download', route => route.fulfill({ json: { jobId: 'zip-id' } }));
  await page.route('**/api/download/jobs/zip-id', route => route.fulfill({ json: { status: 'ready', total: 2 } }));
  await page.goto('/share/demo');
  await page.evaluate(() => {
    document.addEventListener('click', event => {
      if (!(event.target instanceof HTMLAnchorElement) || !event.target.download) return;
      event.preventDefault();
      document.body.dataset.download = event.target.pathname;
    }, true);
  });
  await page.getByRole('button', { name: 'Select', exact: true }).click();
  const tiles = page.getByTestId('gallery-item');
  await tiles.first().click();
  await page.getByRole('button', { name: 'Download (1)' }).click();
  await expect(page.locator('body')).toHaveAttribute('data-download', /\/api\/assets\/[^/]+\/original$/);
  await tiles.nth(1).click();
  await page.getByRole('button', { name: 'Download (2)' }).click();
  const zipPath = '/share/demo/api/download/jobs/zip-id/file';
  await expect(page.locator('body')).toHaveAttribute('data-download', zipPath);
  const retry = page.getByRole('link', { name: 'Download ZIP again' });
  await expect(retry).toHaveAttribute('href', zipPath);
  await page.evaluate(() => { delete document.body.dataset.download; });
  await retry.click();
  await expect(page.locator('body')).toHaveAttribute('data-download', zipPath);
});

test('shows a preparation error if the ZIP job fails', async ({ page }) => {
  await mockAlbum(page);
  await page.route('**/api/assets/download', route => route.fulfill({ json: { jobId: 'zip-id' } }));
  await page.route('**/api/download/jobs/zip-id', route => route.fulfill({ json: { status: 'failed' } }));
  await page.goto('/share/demo');
  await page.getByRole('button', { name: 'Select', exact: true }).click();
  await page.getByRole('button', { name: 'Select all', exact: true }).click();
  await page.getByRole('button', { name: 'Download (16)' }).click();
  await expect(page.getByText('Could not download ZIP')).toBeVisible();
  await expect(page.getByRole('link', { name: 'Download ZIP again' })).toHaveCount(0);
});

test('rejects oversized ZIP selections before fetching the rest of the album', async ({ page }) => {
  let pageRequests = 0;
  await mockAlbum(page);
  await page.route('**/api/shared-links/me*', route => {
    pageRequests++;
    return route.fulfill({ json: {
      id: 'large', type: 'ALBUM', allowDownload: true, expiresAt: null,
      remainingMonths: ['2026-06-01'],
      album: { id: 'album-id', albumName: 'Large album', assetCount: 10001, assets },
    } });
  });
  await page.setViewportSize({ width: 390, height: 600 });
  await page.goto('/share/demo');
  await page.getByRole('button', { name: 'Select', exact: true }).click();
  await page.getByRole('button', { name: 'Select all', exact: true }).click();
  await expect(page.getByText('Select up to 10,000 items per ZIP.')).toBeVisible();
  expect(pageRequests).toBe(1);
});
