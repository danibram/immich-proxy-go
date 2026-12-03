import { expect, test } from '@playwright/test';

const assetOne = '11111111-1111-4111-8111-111111111111';
const assetTwo = '22222222-2222-4222-8222-222222222222';

test.use({ colorScheme: 'dark' });

test('deep link opens viewer, zoom requests fullsize, and Back returns to gallery', async ({ page }) => {
  const requestedSizes: string[] = [];
  const png = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
    'base64'
  );

  await page.route('**/share/demo/api/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/shared-links/me')) {
      await route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'share-id',
          key: 'demo',
          type: 'INDIVIDUAL',
          allowDownload: true,
          allowUpload: false,
          showMetadata: false,
          downloadQuality: 'original',
          zoomQuality: 'fullsize',
          assets: [
            {
              id: assetOne,
              type: 'IMAGE',
              originalFileName: 'one.jpg',
              ratio: 1.5,
              fileCreatedAt: '2026-07-13T10:00:00Z',
              localDateTime: '2026-07-13T10:00:00Z',
            },
            {
              id: assetTwo,
              type: 'IMAGE',
              originalFileName: 'two.jpg',
              ratio: 1.5,
              fileCreatedAt: '2026-07-12T10:00:00Z',
              localDateTime: '2026-07-12T10:00:00Z',
            },
          ],
        }),
      });
      return;
    }
    if (url.pathname.includes('/thumbnail.')) {
      requestedSizes.push(url.searchParams.get('size') ?? '');
      await route.fulfill({ contentType: 'image/png', body: png });
      return;
    }
    await route.fulfill({ status: 404 });
  });

  await page.goto(`/share/demo#${assetOne}`);
  await expect(page.getByTestId('asset-viewer')).toBeVisible();
  await expect(page.locator('.album')).toHaveAttribute('data-theme', 'dark');
  await expect(page).toHaveURL(new RegExp(`#${assetOne}$`));

  await page.getByRole('button', { name: 'Zoom in' }).click();
  await expect(page.locator('.vw-stage')).toHaveClass(/is-zoomed/);
  await expect.poll(() => requestedSizes).toContain('fullsize');

  await page.getByRole('button', { name: 'Enter fullscreen' }).click();
  await expect.poll(() => page.evaluate(() => Boolean(document.fullscreenElement))).toBe(true);
  await page.getByRole('button', { name: 'Exit fullscreen' }).click();
  await expect.poll(() => page.evaluate(() => Boolean(document.fullscreenElement))).toBe(false);

  await page.goBack();
  await expect(page.getByTestId('asset-viewer')).toBeHidden();
  await expect(page).toHaveURL(/\/share\/demo$/);
  await expect(page.getByTestId('share-gallery')).toBeVisible();
});

test('browser Back steps through viewed images before closing the viewer', async ({ page }) => {
  const png = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
    'base64'
  );

  await page.route('**/share/demo/api/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/shared-links/me')) {
      await route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'share-id',
          key: 'demo',
          type: 'INDIVIDUAL',
          allowDownload: true,
          allowUpload: false,
          showMetadata: false,
          downloadQuality: 'original',
          zoomQuality: 'preview',
          assets: [
            {
              id: assetOne,
              type: 'IMAGE',
              originalFileName: 'one.jpg',
              ratio: 1.5,
              fileCreatedAt: '2026-07-13T10:00:00Z',
              localDateTime: '2026-07-13T10:00:00Z',
            },
            {
              id: assetTwo,
              type: 'IMAGE',
              originalFileName: 'two.jpg',
              ratio: 1.5,
              fileCreatedAt: '2026-07-12T10:00:00Z',
              localDateTime: '2026-07-12T10:00:00Z',
            },
          ],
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

  await page.goto(`/share/demo#${assetOne}`);
  await expect(page.getByTestId('asset-viewer')).toBeVisible();
  await expect(page.getByTestId('viewer-count')).toHaveText('1 / 2');

  await page.keyboard.press('ArrowRight');
  await expect(page.getByTestId('viewer-count')).toHaveText('2 / 2');
  await expect(page).toHaveURL(new RegExp(`#${assetTwo}$`));

  await page.goBack();
  await expect(page.getByTestId('asset-viewer')).toBeVisible();
  await expect(page.getByTestId('viewer-count')).toHaveText('1 / 2');
  await expect(page).toHaveURL(new RegExp(`#${assetOne}$`));

  await page.goForward();
  await expect(page.getByTestId('viewer-count')).toHaveText('2 / 2');

  await page.getByRole('button', { name: 'Close' }).click();
  await expect(page.getByTestId('asset-viewer')).toBeHidden();
  await expect(page).toHaveURL(/\/share\/demo$/);
  await expect(page.getByTestId('share-gallery')).toBeVisible();
});

test('grid loads thumbnails, viewer shows an instant poster then the preview', async ({ page }) => {
  const requested: Array<{ size: string; retry: boolean }> = [];
  const png = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
    'base64'
  );
  let releasePreview: () => void = () => {};
  const previewGate = new Promise<void>((resolve) => (releasePreview = resolve));

  await page.route('**/share/demo/api/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/shared-links/me')) {
      await route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'share-id',
          key: 'demo',
          type: 'INDIVIDUAL',
          allowDownload: true,
          allowUpload: false,
          showMetadata: false,
          downloadQuality: 'original',
          zoomQuality: 'preview',
          assets: [
            {
              id: assetOne,
              type: 'IMAGE',
              originalFileName: 'one.jpg',
              ratio: 1.5,
              fileCreatedAt: '2026-07-13T10:00:00Z',
              localDateTime: '2026-07-13T10:00:00Z',
            },
          ],
        }),
      });
      return;
    }
    if (url.pathname.includes('/thumbnail.')) {
      const size = url.searchParams.get('size') ?? '';
      requested.push({ size, retry: url.searchParams.has('retry') });
      if (size === 'preview') await previewGate;
      await route.fulfill({ contentType: 'image/png', body: png });
      return;
    }
    await route.fulfill({ status: 404 });
  });

  await page.goto('/share/demo');
  await expect(page.getByTestId('share-gallery')).toBeVisible();

  const supportsViewTransitions = await page.evaluate(
    () => typeof (document as Document & { startViewTransition?: unknown }).startViewTransition === 'function'
  );
  await page.evaluate(() => {
    type TransitionWindow = Window & {
      viewerTransitionDirections?: string[];
      viewerTransitionReadyStates?: string[];
      viewerTransitionBlendModes?: Array<Record<string, string>>;
    };
    type TransitionDocument = Document & {
      startViewTransition?: (update: () => void) => { ready: Promise<unknown> };
    };
    const transitionWindow = window as TransitionWindow;
    transitionWindow.viewerTransitionDirections = [];
    transitionWindow.viewerTransitionReadyStates = [];
    transitionWindow.viewerTransitionBlendModes = [];
    new MutationObserver(() => {
      const direction = document.documentElement.dataset.viewerTransition;
      const directions = transitionWindow.viewerTransitionDirections!;
      if (direction && directions.at(-1) !== direction) directions.push(direction);
    }).observe(document.documentElement, { attributes: true, attributeFilter: ['data-viewer-transition'] });

    const transitionDocument = document as TransitionDocument;
    const nativeStart = transitionDocument.startViewTransition?.bind(document);
    if (nativeStart) {
      transitionDocument.startViewTransition = (update) => {
        const transition = nativeStart(update);
        void transition.ready.then(
          () => {
            const pseudoStyle = (pseudo: string) => getComputedStyle(document.documentElement, pseudo);
            transitionWindow.viewerTransitionBlendModes!.push({
              rootOld: pseudoStyle('::view-transition-old(root)').mixBlendMode,
              rootNew: pseudoStyle('::view-transition-new(root)').mixBlendMode,
              photoOld: pseudoStyle('::view-transition-old(viewer-photo)').mixBlendMode,
              photoNew: pseudoStyle('::view-transition-new(viewer-photo)').mixBlendMode,
            });
            transitionWindow.viewerTransitionReadyStates!.push('ready');
          },
          () => transitionWindow.viewerTransitionReadyStates!.push('skipped')
        );
        return transition;
      };
    }
  });

  await expect.poll(() => requested.length).toBeGreaterThan(0);
  expect(requested.every((r) => r.size === 'thumbnail')).toBe(true);

  await page.getByTestId('gallery-item').first().click();
  await expect(page.getByTestId('asset-viewer')).toBeVisible();
  if (supportsViewTransitions) {
    await expect
      .poll(() =>
        page.evaluate(
          () => (window as Window & { viewerTransitionDirections?: string[] }).viewerTransitionDirections
        )
      )
      .toContain('open');
    await expect
      .poll(() =>
        page.evaluate(
          () => (window as Window & { viewerTransitionReadyStates?: string[] }).viewerTransitionReadyStates
        )
      )
      .toContain('ready');
    await expect
      .poll(() =>
        page.evaluate(
          () => (window as Window & { viewerTransitionBlendModes?: Array<Record<string, string>> })
            .viewerTransitionBlendModes?.[0]
        )
      )
      .toEqual({ rootOld: 'normal', rootNew: 'normal', photoOld: 'normal', photoNew: 'normal' });
    await expect
      .poll(() => page.evaluate(() => document.documentElement.dataset.viewerTransition ?? null))
      .toBeNull();
    expect(
      await page.getByTestId('asset-viewer').evaluate((viewer) => getComputedStyle(viewer).animationName)
    ).toBe('none');
  }
  await expect(page.getByTestId('viewer-poster')).toBeVisible();
  await expect.poll(() => requested.some((r) => r.size === 'preview')).toBe(true);

  releasePreview();
  await expect(page.getByTestId('viewer-poster')).toBeHidden();
  expect(requested.every((r) => !r.retry)).toBe(true);

  await page.getByRole('button', { name: 'Close' }).click();
  await expect(page.getByTestId('asset-viewer')).toBeHidden();
  if (supportsViewTransitions) {
    await expect
      .poll(() =>
        page.evaluate(
          () => (window as Window & { viewerTransitionDirections?: string[] }).viewerTransitionDirections
        )
      )
      .toContain('close');
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            (window as Window & { viewerTransitionReadyStates?: string[] }).viewerTransitionReadyStates?.filter(
              (state) => state === 'ready'
            ).length
        )
      )
      .toBe(2);
  }
});

test('a failed tile retries once with a retry marker and then recovers', async ({ page }) => {
  const thumbAttempts: string[] = [];
  const png = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
    'base64'
  );

  await page.route('**/share/demo/api/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/shared-links/me')) {
      await route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'share-id',
          key: 'demo',
          type: 'INDIVIDUAL',
          allowDownload: true,
          allowUpload: false,
          showMetadata: false,
          downloadQuality: 'original',
          zoomQuality: 'preview',
          assets: [
            {
              id: assetOne,
              type: 'IMAGE',
              originalFileName: 'one.jpg',
              ratio: 1.5,
              fileCreatedAt: '2026-07-13T10:00:00Z',
              localDateTime: '2026-07-13T10:00:00Z',
            },
          ],
        }),
      });
      return;
    }
    if (url.pathname.includes('/thumbnail.')) {
      thumbAttempts.push(url.search);
      if (url.searchParams.has('retry')) {
        await route.fulfill({ contentType: 'image/png', body: png });
      } else {
        await route.fulfill({ status: 502, body: 'upstream unavailable' });
      }
      return;
    }
    await route.fulfill({ status: 404 });
  });

  await page.goto('/share/demo');
  await expect(page.getByTestId('share-gallery')).toBeVisible();

  const thumb = page.getByTestId('gallery-thumb');
  await expect
    .poll(() => thumb.evaluate((el: HTMLImageElement) => el.complete && el.naturalWidth > 0), {
      timeout: 10_000,
    })
    .toBe(true);

  expect(thumbAttempts[0]).not.toContain('retry=1');
  expect(thumbAttempts.some((search) => search.includes('retry=1'))).toBe(true);
  await expect(page.getByTestId('gallery-thumb-broken')).toHaveCount(0);
});

test('fast consecutive swipes each advance one image', async ({ page }) => {
  const png = Buffer.from(
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
    'base64'
  );
  const assetThree = '33333333-3333-4333-8333-333333333333';

  await page.route('**/share/demo/api/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/shared-links/me')) {
      await route.fulfill({
        contentType: 'application/json',
        body: JSON.stringify({
          id: 'share-id',
          key: 'demo',
          type: 'INDIVIDUAL',
          allowDownload: true,
          allowUpload: false,
          showMetadata: false,
          downloadQuality: 'original',
          zoomQuality: 'preview',
          assets: [assetOne, assetTwo, assetThree].map((id, i) => ({
            id,
            type: 'IMAGE',
            originalFileName: `${i}.jpg`,
            ratio: 1.5,
            fileCreatedAt: `2026-07-1${3 - i}T10:00:00Z`,
            localDateTime: `2026-07-1${3 - i}T10:00:00Z`,
          })),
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

  await page.goto(`/share/demo#${assetOne}`);
  await expect(page.getByTestId('asset-viewer')).toBeVisible();
  await expect(page.getByTestId('viewer-count')).toHaveText('1 / 3');

  const stage = page.locator('.vw-stage');
  const box = (await stage.boundingBox())!;
  const cy = box.y + box.height / 2;
  for (let i = 0; i < 2; i++) {
    await page.mouse.move(box.x + box.width * 0.6, cy);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width * 0.25, cy, { steps: 3 });
    await page.mouse.up();
    await page.waitForTimeout(50);
  }

  await expect(page.getByTestId('viewer-count')).toHaveText('3 / 3');
});
