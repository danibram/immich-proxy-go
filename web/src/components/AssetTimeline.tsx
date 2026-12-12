import { Check, ImageOff, Play } from 'lucide-solid';
import { batch, createEffect, createMemo, createSignal, For, onCleanup, onMount, Show, untrack } from 'solid-js';
import type { Accessor } from 'solid-js';
import type { Asset } from '~/api/types';
import { useShareCapture, useShareThumbnail } from '~/demo/context';
import { t } from '~/i18n';
import { formatDuration, groupAssetsByDate } from '~/utils/dateUtils';
import { createRetryingImage } from '~/utils/imageLoader';
import { thumbhashBackground } from '~/utils/thumbhash';
import { findGalleryTransitionTarget, runViewerTransition } from '~/utils/viewTransitions';
import {
  assets,
  isAssetSelected,
  isDateFullySelected,
  isSelectionMode,
  selectAllFromDate,
  selectAsset,
  shareCapabilities,
  toggleAssetSelection,
} from '~/store/share';
import TimelineScrubber from './TimelineScrubber';
import {
  captureAnchor,
  computeRowRange,
  computeTimelineLayout,
  EMPTY_RANGE,
  rangesEqual,
  restoreAnchor,
  type LayoutItem,
  type LayoutMetrics,
  type LayoutRow,
  type RowRange,
  type ScrollAnchor,
  type TimelineLayout,
} from './timeline/layout';

interface Props {
  scrollContainer?: Accessor<HTMLDivElement | undefined>;
}

const OVERSCAN = 1.5;
const FAST_SCROLL_VIEWPORT_FRACTION = 0.75;
const SETTLE_MS = 150;

const FALLBACK_METRICS: LayoutMetrics = {
  rowHeight: 176,
  gap: 3,
  headerHeight: 48,
  groupSpacing: 10,
};

function readMetrics(el: HTMLElement): LayoutMetrics {
  const style = getComputedStyle(el);
  const read = (name: string, fallback: number) => {
    const value = parseFloat(style.getPropertyValue(name));
    return Number.isFinite(value) && value > 0 ? value : fallback;
  };
  return {
    rowHeight: read('--gallery-row-height', FALLBACK_METRICS.rowHeight),
    gap: read('--gallery-gap', FALLBACK_METRICS.gap),
    headerHeight: read('--grp-head-h', FALLBACK_METRICS.headerHeight),
    groupSpacing: read('--grp-space', FALLBACK_METRICS.groupSpacing),
  };
}

function unchangedRow(prev: LayoutRow | undefined, row: LayoutRow): boolean {
  return !!prev && prev.kind === 'assets' && row.kind === 'assets' &&
    prev.top === row.top && prev.height === row.height &&
    prev.items.length === row.items.length &&
    prev.items.every((item, index) => {
      const next = row.items[index];
      return item.asset === next.asset && item.left === next.left &&
        item.width === next.width && item.height === next.height;
    });
}

function Thumb(props: { assetId: string }) {
  const thumbnail = useShareThumbnail();
  const loader = createRetryingImage({
    sizes: () => ['thumbnail'] as const,
    urlFor: (size, retry) => thumbnail(props.assetId, size, retry),
    key: () => props.assetId,
  });

  return (
    <Show
      when={!loader.failed()}
      fallback={
        <div class="thumb-broken" data-testid="gallery-thumb-broken">
          <ImageOff size={18} />
        </div>
      }
    >
      <img
        ref={loader.attach}
        data-testid="gallery-thumb"
        src={loader.src()}
        alt=""
        decoding="async"
        onLoad={loader.onLoad}
        onError={loader.onError}
      />
    </Show>
  );
}

export default function AssetTimeline(props: Props) {
  const captureEvent = useShareCapture();
  const groupedAssets = createMemo(() => groupAssetsByDate(assets()));

  const virtualize = typeof ResizeObserver !== 'undefined';

  const [box, setBox] = createSignal<HTMLDivElement>();
  const [width, setWidth] = createSignal(0);
  const [viewportH, setViewportH] = createSignal(
    typeof window !== 'undefined' ? window.innerHeight : 900
  );
  const [layoutScrollTop, setLayoutScrollTop] = createSignal(0);
  const [metrics, setMetrics] = createSignal<LayoutMetrics>(FALLBACK_METRICS, {
    equals: (a, b) => a.rowHeight === b.rowHeight && a.gap === b.gap &&
      a.headerHeight === b.headerHeight && a.groupSpacing === b.groupSpacing,
  });
  const [fastScroll, setFastScroll] = createSignal(false);

  const getScrollContainer = () => props.scrollContainer?.();

  const layout = createMemo<TimelineLayout>(() =>
    computeTimelineLayout(groupedAssets(), virtualize ? width() : 1024, metrics())
  );

  const renderRange = createMemo<RowRange>(
    () => {
      const shape = layout();
      if (!virtualize) return { start: 0, end: shape.rows.length - 1 };
      const overscan = viewportH() * OVERSCAN;
      const top = layoutScrollTop() - overscan;
      const bottom = layoutScrollTop() + viewportH() + overscan;
      return computeRowRange(shape, top, bottom);
    },
    EMPTY_RANGE,
    { equals: rangesEqual }
  );

  const [loadRange, setLoadRange] = createSignal<RowRange>(EMPTY_RANGE);
  createEffect(() => {
    const range = renderRange();
    if (!fastScroll()) setLoadRange(range);
  });

  let previousStart = 0;
  const visibleRows = createMemo<LayoutRow[]>((previous) => {
    const { rows } = layout();
    const range = renderRange();
    if (range.end < range.start) return [];
    const visible = rows.slice(range.start, range.end + 1);
    // Solid keys For by reference. Keep mounted thumbnails when older months arrive.
    for (let i = 0; i < visible.length; i++) {
      const prev = previous[range.start + i - previousStart];
      if (prev !== visible[i] && unchangedRow(prev, visible[i])) visible[i] = prev;
    }
    previousStart = range.start;
    return visible;
  }, []);

  const rowLoads = createMemo(() => {
    const render = renderRange();
    const load = loadRange();
    return {
      offset: render.start,
      start: Math.max(render.start, load.start),
      end: Math.min(render.end, load.end),
    };
  });

  let settleTimer: number | null = null;
  let frameId: number | null = null;
  let lastScrollTop: number | null = null;
  let pendingAnchor: ScrollAnchor | null = null;
  let cachedBoxTop = 0;

  function measureBoxTop(container: HTMLElement): number {
    const el = box();
    if (!el) return cachedBoxTop;
    cachedBoxTop =
      el.getBoundingClientRect().top - container.getBoundingClientRect().top + container.scrollTop;
    return cachedBoxTop;
  }

  function armSettleTimer() {
    if (settleTimer !== null) clearTimeout(settleTimer);
    settleTimer = window.setTimeout(() => {
      settleTimer = null;
      requestAnimationFrame(() => {
        if (settleTimer !== null) return;
        const container = getScrollContainer();
        if (container) measureBoxTop(container);
        syncScroll();
        if (settleTimer === null) setFastScroll(false);
      });
    }, SETTLE_MS);
  }

  function syncScroll() {
    const container = getScrollContainer();
    const el = box();
    if (!container || !el) return;

    const top = container.scrollTop - cachedBoxTop;
    const delta = lastScrollTop === null ? 0 : Math.abs(top - lastScrollTop);
    lastScrollTop = top;

    if (delta > viewportH() * FAST_SCROLL_VIEWPORT_FRACTION) {
      setFastScroll(true);
      armSettleTimer();
    }

    setLayoutScrollTop(top);
  }

  function scheduleSync() {
    if (frameId !== null) return;
    frameId = requestAnimationFrame(() => {
      frameId = null;
      syncScroll();
    });
  }

  function settleNow() {
    if (settleTimer !== null) {
      clearTimeout(settleTimer);
      settleTimer = null;
    }
    if (frameId !== null) {
      cancelAnimationFrame(frameId);
      frameId = null;
    }
    const container = getScrollContainer();
    if (container) measureBoxTop(container);
    syncScroll();
    setFastScroll(false);
  }

  function measure() {
    const el = box();
    const container = getScrollContainer();
    if (!el) return;

    const nextWidth = el.clientWidth;
    const current = untrack(width);
    if (nextWidth !== current && current > 0) {
      pendingAnchor = captureAnchor(untrack(layout), untrack(layoutScrollTop));
    }

    batch(() => {
      setMetrics(readMetrics(el));
      setWidth(nextWidth);
      if (container) {
        measureBoxTop(container);
        setViewportH(container.clientHeight || window.innerHeight);
      }
    });
  }

  createEffect(() => {
    const shape = layout();
    const container = getScrollContainer();
    if (!pendingAnchor || !container || shape.rows.length === 0) return;

    const anchor = pendingAnchor;
    pendingAnchor = null;
    requestAnimationFrame(() => {
      const target = restoreAnchor(layout(), anchor);
      if (target === null) return;
      container.scrollTop = target + measureBoxTop(container);
      settleNow();
    });
  });

  onMount(() => {
    if (!virtualize) return;
    const el = box();
    if (!el) return;

    const observer = new ResizeObserver(() => measure());
    observer.observe(el);
    onCleanup(() => observer.disconnect());
    measure();
    syncScroll();
  });

  createEffect(() => {
    const container = getScrollContainer();
    if (!container || !virtualize) return;

    const onScroll = () => scheduleSync();
    const onResize = () => {
      measure();
      scheduleSync();
    };

    container.addEventListener('scroll', onScroll, { passive: true });
    window.addEventListener('resize', onResize);
    measure();
    syncScroll();

    onCleanup(() => {
      container.removeEventListener('scroll', onScroll);
      window.removeEventListener('resize', onResize);
    });
  });

  onCleanup(() => {
    if (settleTimer !== null) clearTimeout(settleTimer);
    if (frameId !== null) cancelAnimationFrame(frameId);
  });

  let longPressTimer: number | null = null;
  let longPressAsset: Asset | null = null;

  function handleAssetActivation(asset: Asset, sourceElement: HTMLElement, event: Event) {
    if (isSelectionMode()) {
      event.preventDefault();
      toggleAssetSelection(asset.id);
      return;
    }

    const index = assets().findIndex((a) => a.id === asset.id);
    runViewerTransition({
      direction: 'open',
      oldElement:
        asset.type === 'IMAGE'
          ? findGalleryTransitionTarget(asset.id, sourceElement) ?? sourceElement
          : undefined,
      update: () => selectAsset(asset, index),
    });
  }

  function handleAssetLongPress(asset: Asset) {
    if (!shareCapabilities().canDownload) return;
    if (!isSelectionMode()) {
      captureEvent('selection_mode_enabled', { source: 'long_press' });
    }
    toggleAssetSelection(asset.id);
  }

  function handleTouchStartAsset(asset: Asset) {
    longPressAsset = asset;
    longPressTimer = window.setTimeout(() => {
      if (longPressAsset) {
        handleAssetLongPress(longPressAsset);
        longPressAsset = null;
      }
    }, 500);
  }

  function handleTouchEndAsset() {
    if (longPressTimer) {
      clearTimeout(longPressTimer);
      longPressTimer = null;
    }
    longPressAsset = null;
  }

  onCleanup(() => {
    if (longPressTimer !== null) clearTimeout(longPressTimer);
  });

  const px = (value: number) => `${value}px`;

  function renderItem(item: LayoutItem, load: () => boolean) {
    const asset = item.asset;
    const selected = () => isAssetSelected(asset.id);

    return (
      <div
        data-testid="gallery-item"
        data-asset-type={asset.type}
        class={`gallery-item ${selected() ? 'is-selected' : ''} ${isSelectionMode() ? 'is-selecting' : ''}`}
        style={{
          left: px(item.left),
          width: px(item.width),
          height: px(item.height),
        }}
        onClick={(e) => handleAssetActivation(asset, e.currentTarget, e)}
        onKeyDown={(e) => {
          if (e.key !== 'Enter' && e.key !== ' ') return;
          e.preventDefault();
          handleAssetActivation(asset, e.currentTarget, e);
        }}
        onTouchStart={() => handleTouchStartAsset(asset)}
        onTouchEnd={handleTouchEndAsset}
        onTouchCancel={handleTouchEndAsset}
        role="button"
        tabIndex={0}
      >
        <div
          class="thumb-img-slot"
          data-testid="gallery-thumb-slot"
          data-view-transition-asset-id={asset.id}
          style={{ 'background-image': thumbhashBackground(asset.thumbhash) }}
        >
          <Show when={load()}>
            <Thumb assetId={asset.id} />
          </Show>
        </div>
        <div class="thumb-veil" />

        <Show when={asset.type === 'VIDEO'}>
          <div class="thumb-vid">
            <Play size={10} fill="white" stroke-width={0} />
            <Show when={asset.duration && formatDuration(asset.duration)}>
              {formatDuration(asset.duration)}
            </Show>
          </div>
        </Show>

        <Show when={isSelectionMode() || selected()}>
          <div
            class={`thumb-mark ${selected() ? 'is-on' : ''}`}
            onClick={(e) => {
              e.stopPropagation();
              toggleAssetSelection(asset.id);
            }}
          >
            <Show when={selected()}>
              <Check size={12} stroke-width={3} />
            </Show>
          </div>
        </Show>
      </div>
    );
  }

  return (
    <>
      <div
        ref={setBox}
        class="vtl"
        data-testid="virtual-timeline"
        style={{ position: 'relative', height: px(layout().totalHeight) }}
      >
        <For each={visibleRows()}>
          {(row, i) => (
            <Show
              when={row.kind === 'assets'}
              fallback={
                <div
                  id={`group-${row.group.date}`}
                  data-group-date={row.group.date}
                  class="grp"
                  style={{ position: 'absolute', top: px(row.top), left: 0, right: 0, height: px(row.height) }}
                >
                  <div class="grp-head">
                    <Show when={isSelectionMode()}>
                      <button
                        type="button"
                        class={`grp-sel ${isDateFullySelected(row.group.date) ? 'is-on' : ''}`}
                        aria-label={t().selectAllFromDate(row.group.label)}
                        onClick={() => selectAllFromDate(row.group.date)}
                      >
                        <Show when={isDateFullySelected(row.group.date)}>
                          <Check size={14} stroke-width={3} />
                        </Show>
                      </button>
                    </Show>
                    <div class="grp-title">
                      <span class="grp-date">{row.group.label}</span>
                    </div>
                  </div>
                </div>
              }
            >
              <div
                class={`vrow ${isSelectionMode() ? 'is-selecting' : ''}`}
                style={{ position: 'absolute', top: px(row.top), left: 0, right: 0, height: px(row.height) }}
              >
                <For each={row.items}>
                  {(item) => {
                    const load = () => {
                      const loads = rowLoads();
                      const rowIndex = loads.offset + i();
                      return rowIndex >= loads.start && rowIndex <= loads.end;
                    };
                    return renderItem(item, load);
                  }}
                </For>
              </div>
            </Show>
          )}
        </For>
      </div>

      <TimelineScrubber
        scrollContainer={props.scrollContainer}
        groupedAssets={groupedAssets}
        layout={layout}
        layoutTop={() => cachedBoxTop}
      />
    </>
  );
}
