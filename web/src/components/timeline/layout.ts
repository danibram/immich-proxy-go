import type { Asset } from '~/api/types';
import type { DateGroup } from '~/utils/dateUtils';

export interface LayoutItem {
  asset: Asset;
  left: number;
  width: number;
  height: number;
}

export interface LayoutRow {
  kind: 'header' | 'assets';
  top: number;
  height: number;
  group: DateGroup;
  items: LayoutItem[];
}

export interface GroupLayout {
  group: DateGroup;
  top: number;
  height: number;
  firstRowIndex: number;
  rowCount: number;
}

export interface TimelineLayout {
  rows: LayoutRow[];
  groups: GroupLayout[];
  totalHeight: number;
  width: number;
}

export interface LayoutMetrics {
  rowHeight: number;
  gap: number;
  headerHeight: number;
  groupSpacing: number;
}

export const RATIO_MIN = 0.4;
export const RATIO_MAX = 2.5;

function isRotated90or270(orientation?: string): boolean {
  if (!orientation) return false;
  const rotatedValues = ['5', '6', '7', '8'];
  const rotatedStrings = ['90', '270'];

  if (rotatedValues.includes(orientation)) return true;
  return rotatedStrings.some((deg) => orientation.includes(deg));
}

export function getAspectRatio(asset: Asset): number {
  if (asset.ratio && asset.ratio > 0) {
    return clampRatio(asset.ratio);
  }

  const width = asset.exifInfo?.exifImageWidth;
  const height = asset.exifInfo?.exifImageHeight;
  const orientation = asset.exifInfo?.orientation;

  if (width && height && height > 0) {
    let aspectRatio = width / height;

    if (isRotated90or270(orientation)) {
      aspectRatio = height / width;
    }

    return clampRatio(aspectRatio);
  }

  return 1;
}

function clampRatio(ratio: number): number {
  if (!Number.isFinite(ratio) || ratio <= 0) return 1;
  return Math.max(RATIO_MIN, Math.min(RATIO_MAX, ratio));
}

interface PendingItem {
  asset: Asset;
  ratio: number;
}

function buildGroupRows(
  group: DateGroup,
  width: number,
  y: number,
  metrics: LayoutMetrics
): { rows: LayoutRow[]; bottom: number } {
  const { rowHeight, gap } = metrics;
  const rows: LayoutRow[] = [];
  let pending: PendingItem[] = [];
  let pendingRatio = 0;

  const rowWidthAt = (height: number, extraRatio = 0, extraCount = 0) => {
    const count = pending.length + extraCount;
    return (pendingRatio + extraRatio) * height + gap * Math.max(0, count - 1);
  };

  const flush = (justify: boolean) => {
    if (pending.length === 0) return;

    const gaps = gap * (pending.length - 1);
    const justifiedHeight = pendingRatio > 0 ? (width - gaps) / pendingRatio : rowHeight;
    const height = justify
      ? justifiedHeight
      :
        Math.min(rowHeight, justifiedHeight);
    const safeHeight = Math.max(1, height);

    const items: LayoutItem[] = [];
    let x = 0;
    for (const entry of pending) {
      const itemWidth = entry.ratio * safeHeight;
      items.push({ asset: entry.asset, left: x, width: itemWidth, height: safeHeight });
      x += itemWidth + gap;
    }

    rows.push({ kind: 'assets', top: y, height: safeHeight, group, items });
    y += safeHeight + gap;
    pending = [];
    pendingRatio = 0;
  };

  for (const asset of group.assets) {
    const ratio = getAspectRatio(asset);
    if (pending.length > 0 && rowWidthAt(rowHeight, ratio, 1) > width) {
      if (rowWidthAt(rowHeight) < width * 0.66) {
        pending.push({ asset, ratio });
        pendingRatio += ratio;
        flush(true);
        continue;
      }
      flush(true);
    }

    pending.push({ asset, ratio });
    pendingRatio += ratio;
    if (rowWidthAt(rowHeight) >= width) {
      flush(true);
    }
  }
  flush(false);

  const bottom = rows.length > 0 ? y - gap : y;
  return { rows, bottom };
}

export function computeTimelineLayout(
  groups: DateGroup[],
  width: number,
  metrics: LayoutMetrics
): TimelineLayout {
  const rows: LayoutRow[] = [];
  const groupLayouts: GroupLayout[] = [];

  if (width <= 0 || groups.length === 0) {
    return { rows, groups: groupLayouts, totalHeight: 0, width: Math.max(0, width) };
  }

  let y = 0;
  for (const group of groups) {
    y += metrics.groupSpacing;
    const groupTop = y;
    const firstRowIndex = rows.length;

    rows.push({ kind: 'header', top: y, height: metrics.headerHeight, group, items: [] });
    y += metrics.headerHeight;

    const built = buildGroupRows(group, width, y, metrics);
    rows.push(...built.rows);
    y = built.bottom;

    groupLayouts.push({
      group,
      top: groupTop,
      height: y - groupTop,
      firstRowIndex,
      rowCount: rows.length - firstRowIndex,
    });
  }

  return { rows, groups: groupLayouts, totalHeight: y, width };
}

export interface RowRange {
  start: number;
  end: number;
}

export const EMPTY_RANGE: RowRange = { start: 0, end: -1 };

export function computeRowRange(layout: TimelineLayout, top: number, bottom: number): RowRange {
  const rows = layout.rows;
  if (rows.length === 0 || bottom < top) return EMPTY_RANGE;

  let lo = 0;
  let hi = rows.length - 1;
  let start = rows.length;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (rows[mid].top + rows[mid].height > top) {
      start = mid;
      hi = mid - 1;
    } else {
      lo = mid + 1;
    }
  }
  if (start >= rows.length) return EMPTY_RANGE;

  lo = start;
  hi = rows.length - 1;
  let end = start - 1;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (rows[mid].top < bottom) {
      end = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  if (end < start) return EMPTY_RANGE;

  return { start, end };
}

export function rangesEqual(a: RowRange, b: RowRange): boolean {
  return a.start === b.start && a.end === b.end;
}

export function findGroupAt(layout: TimelineLayout, y: number): GroupLayout | undefined {
  const groups = layout.groups;
  if (groups.length === 0) return undefined;
  if (y < groups[0].top) return groups[0];

  let lo = 0;
  let hi = groups.length - 1;
  let found = 0;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (groups[mid].top <= y) {
      found = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return groups[found];
}

export interface ScrollAnchor {
  assetId: string;
  offset: number;
}

export function captureAnchor(layout: TimelineLayout, top: number): ScrollAnchor | null {
  const range = computeRowRange(layout, top, top + 1);
  if (range.end < range.start) return null;

  for (let i = range.start; i < layout.rows.length; i++) {
    const row = layout.rows[i];
    if (row.kind !== 'assets' || row.items.length === 0) continue;
    return { assetId: row.items[0].asset.id, offset: top - row.top };
  }
  return null;
}

export function restoreAnchor(layout: TimelineLayout, anchor: ScrollAnchor): number | null {
  for (const row of layout.rows) {
    if (row.kind !== 'assets') continue;
    if (row.items.some((item) => item.asset.id === anchor.assetId)) {
      return row.top + anchor.offset;
    }
  }
  return null;
}
