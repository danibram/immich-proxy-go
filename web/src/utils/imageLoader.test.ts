import { createRoot, createSignal } from 'solid-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createRetryingImage, IMAGE_RETRY_DELAY_MS, type RetryingImage } from './imageLoader';

type Size = 'fullsize' | 'preview' | 'thumbnail';

const urlFor = (size: Size, retry: boolean) => `/thumb?size=${size}${retry ? '&retry=1' : ''}`;

describe('createRetryingImage', () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  function withLoader(
    sizes: () => readonly Size[],
    run: (loader: RetryingImage) => void
  ) {
    createRoot((dispose) => {
      const loader = createRetryingImage({ sizes, urlFor });
      try {
        run(loader);
      } finally {
        dispose();
      }
    });
  }

  it('starts with the first size and a clean URL (no retry marker)', () => {
    withLoader(
      () => ['thumbnail'],
      (loader) => {
        expect(loader.src()).toBe('/thumb?size=thumbnail');
        expect(loader.failed()).toBe(false);
        expect(loader.loaded()).toBe(false);
      }
    );
  });

  it('retries the same size once after a backoff, with the retry marker', () => {
    withLoader(
      () => ['thumbnail'],
      (loader) => {
        loader.onError();
        expect(loader.src()).toBe('/thumb?size=thumbnail');
        expect(loader.failed()).toBe(false);

        vi.advanceTimersByTime(IMAGE_RETRY_DELAY_MS);
        expect(loader.src()).toBe('/thumb?size=thumbnail&retry=1');
      }
    );
  });

  it('fails permanently after the retry of the last size', () => {
    withLoader(
      () => ['thumbnail'],
      (loader) => {
        loader.onError();
        vi.advanceTimersByTime(IMAGE_RETRY_DELAY_MS);
        loader.onError();
        expect(loader.failed()).toBe(true);
        expect(loader.src()).toBeUndefined();
      }
    );
  });

  it('downgrades through the size ladder before failing', () => {
    withLoader(
      () => ['preview', 'thumbnail'],
      (loader) => {
        expect(loader.src()).toBe('/thumb?size=preview');

        loader.onError();
        vi.advanceTimersByTime(IMAGE_RETRY_DELAY_MS);
        expect(loader.src()).toBe('/thumb?size=preview&retry=1');

        loader.onError();
        expect(loader.src()).toBe('/thumb?size=thumbnail');

        loader.onError();
        vi.advanceTimersByTime(IMAGE_RETRY_DELAY_MS);
        expect(loader.src()).toBe('/thumb?size=thumbnail&retry=1');

        loader.onError();
        expect(loader.failed()).toBe(true);
      }
    );
  });

  it('ignores error events while the backoff timer is pending', () => {
    withLoader(
      () => ['preview', 'thumbnail'],
      (loader) => {
        loader.onError();
        loader.onError();
        loader.onError();
        vi.advanceTimersByTime(IMAGE_RETRY_DELAY_MS);
        expect(loader.src()).toBe('/thumb?size=preview&retry=1');
      }
    );
  });

  it('tracks load state', () => {
    withLoader(
      () => ['thumbnail'],
      (loader) => {
        expect(loader.loaded()).toBe(false);
        loader.onLoad();
        expect(loader.loaded()).toBe(true);
      }
    );
  });

  it('resets the machine when the key (asset) changes on a reused slide', () => {
    createRoot((dispose) => {
      const [assetId, setAssetId] = createSignal('asset-a');
      const loader = createRetryingImage({
        sizes: () => ['preview', 'thumbnail'] as const,
        urlFor,
        key: assetId,
      });

      loader.onLoad();
      expect(loader.loaded()).toBe(true);

      setAssetId('asset-b');
      expect(loader.loaded()).toBe(false);
      expect(loader.failed()).toBe(false);
      expect(loader.src()).toBe('/thumb?size=preview');

      dispose();
    });
  });

  it('resets the machine when the size ladder changes (viewer zoom)', () => {
    createRoot((dispose) => {
      const [sizes, setSizes] = createSignal<readonly Size[]>(['preview', 'thumbnail']);
      const loader = createRetryingImage({ sizes, urlFor });

      loader.onError();
      vi.advanceTimersByTime(IMAGE_RETRY_DELAY_MS);
      loader.onError();
      loader.onError();
      vi.advanceTimersByTime(IMAGE_RETRY_DELAY_MS);
      loader.onError();
      expect(loader.failed()).toBe(true);

      setSizes(['fullsize', 'preview', 'thumbnail']);
      expect(loader.failed()).toBe(false);
      expect(loader.loaded()).toBe(false);
      expect(loader.src()).toBe('/thumb?size=fullsize');

      dispose();
    });
  });

  describe('attach (already-complete element)', () => {
    it('marks loaded when a reset leaves an element already complete for the current src', async () => {
      const [key, setKey] = createSignal('asset-1');
      let loader!: RetryingImage;
      const dispose = createRoot((d) => {
        loader = createRetryingImage({
          sizes: () => ['preview', 'thumbnail'] as const,
          urlFor: (size, retry) => `/thumb-${key() === 'asset-1' ? 'a' : 'b'}?size=${size}${retry ? '&retry=1' : ''}`,
          key,
        });
        return d;
      });

      const el = {
        complete: true,
        naturalWidth: 800,
        src: 'https://example.com/thumb-b?size=preview',
      } as HTMLImageElement;
      loader.attach(el);
      loader.onLoad();
      expect(loader.loaded()).toBe(true);

      setKey('asset-2');
      expect(loader.loaded()).toBe(false);
      await Promise.resolve();
      expect(loader.loaded()).toBe(true);
    });

    it('does not mark loaded when the element holds a different src', async () => {
      const [key, setKey] = createSignal('asset-1');
      let loader!: RetryingImage;
      createRoot(() => {
        loader = createRetryingImage({
          sizes: () => ['preview'] as const,
          urlFor: () => (key() === 'asset-1' ? '/thumb-a?size=preview' : '/thumb-b?size=preview'),
          key,
        });
      });

      const el = {
        complete: true,
        naturalWidth: 800,
        src: 'https://example.com/thumb-a?size=preview',
      } as HTMLImageElement;
      loader.attach(el);
      loader.onLoad();

      setKey('asset-2');
      await Promise.resolve();
      expect(loader.loaded()).toBe(false);
    });
  });
});
