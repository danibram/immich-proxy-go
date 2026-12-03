import { createComputed, createSignal, on, onCleanup, untrack } from 'solid-js';

export const IMAGE_RETRY_DELAY_MS = 600;

interface Attempt {
  index: number;
  retry: boolean;
}

export interface RetryingImage {
  src: () => string | undefined;
  failed: () => boolean;
  loaded: () => boolean;
  onLoad: () => void;
  onError: () => void;
  attach: (el: HTMLImageElement) => void;
}

export function createRetryingImage<Size extends string>(options: {
  sizes: () => readonly Size[];
  urlFor: (size: Size, retry: boolean) => string;
  key?: () => string;
  retryDelayMs?: number;
}): RetryingImage {
  const retryDelayMs = options.retryDelayMs ?? IMAGE_RETRY_DELAY_MS;
  const [attempt, setAttempt] = createSignal<Attempt | null>({ index: 0, retry: false });
  const [loaded, setLoaded] = createSignal(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let element: HTMLImageElement | undefined;

  const currentSrc = (): string | undefined => {
    const current = attempt();
    if (!current) return undefined;
    const sizes = options.sizes();
    const size = sizes[Math.min(current.index, sizes.length - 1)];
    return size === undefined ? undefined : options.urlFor(size, current.retry);
  };

  const checkAlreadyComplete = () => {
    queueMicrotask(() => {
      const el = element;
      const src = untrack(currentSrc);
      if (!el || !src || untrack(loaded)) return;
      if (el.complete && el.naturalWidth > 0 && el.src.endsWith(src)) {
        setLoaded(true);
      }
    });
  };

  const clearTimer = () => {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  };

  createComputed(
    on(
      () => `${options.key?.() ?? ''}::${options.sizes().join('|')}`,
      () => {
        clearTimer();
        setAttempt({ index: 0, retry: false });
        setLoaded(false);
        checkAlreadyComplete();
      },
      { defer: true }
    )
  );

  onCleanup(clearTimer);

  return {
    src: currentSrc,
    failed: () => attempt() === null,
    loaded,
    onLoad: () => setLoaded(true),
    attach: (el: HTMLImageElement) => {
      element = el;
      checkAlreadyComplete();
    },
    onError: () => {
      const current = untrack(attempt);
      if (!current || timer !== undefined) return;
      if (!current.retry) {
        timer = setTimeout(() => {
          timer = undefined;
          setAttempt({ index: current.index, retry: true });
        }, retryDelayMs);
        return;
      }
      const sizes = untrack(() => options.sizes());
      if (current.index + 1 < sizes.length) {
        setAttempt({ index: current.index + 1, retry: false });
      } else {
        setAttempt(null);
      }
    },
  };
}
