export const DEFAULT_EMA_ALPHA = 0.1;

export class ThroughputEstimator {
  private emaBps: number | null = null;
  private lastBytes: number | null = null;
  private lastTimeMs: number | null = null;

  constructor(private readonly alpha: number = DEFAULT_EMA_ALPHA) {}

  update(totalBytes: number, nowMs: number): void {
    if (this.lastBytes === null || this.lastTimeMs === null) {
      this.lastBytes = totalBytes;
      this.lastTimeMs = nowMs;
      return;
    }
    const dtMs = nowMs - this.lastTimeMs;
    if (dtMs < 250) return;
    const deltaBytes = totalBytes - this.lastBytes;
    if (deltaBytes < 0) {
      this.lastBytes = totalBytes;
      this.lastTimeMs = nowMs;
      return;
    }
    const rate = (deltaBytes / dtMs) * 1000;
    this.emaBps = this.emaBps === null ? rate : this.alpha * rate + (1 - this.alpha) * this.emaBps;
    this.lastBytes = totalBytes;
    this.lastTimeMs = nowMs;
  }

  get bytesPerSecond(): number | null {
    return this.emaBps;
  }

  etaSeconds(remainingBytes: number): number | null {
    if (this.emaBps === null || this.emaBps <= 0) return null;
    if (remainingBytes <= 0) return 0;
    return remainingBytes / this.emaBps;
  }

  reset(): void {
    this.emaBps = null;
    this.lastBytes = null;
    this.lastTimeMs = null;
  }
}

export type CoarseEta =
  | { unit: 'seconds'; value: number }
  | { unit: 'minutes'; value: number }
  | { unit: 'hours'; value: number };

export function coarseEta(seconds: number): CoarseEta {
  if (seconds < 60) {
    return { unit: 'seconds', value: Math.max(10, Math.ceil(seconds / 10) * 10) };
  }
  const minutes = seconds / 60;
  if (minutes < 90) {
    return { unit: 'minutes', value: Math.max(1, Math.round(minutes)) };
  }
  return { unit: 'hours', value: Math.max(2, Math.round(minutes / 60)) };
}
