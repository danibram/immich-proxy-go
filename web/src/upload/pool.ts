export interface PoolItemSize {
  bytes: number;
}

export interface AdaptivePolicyOptions {
  maxConcurrency?: number;
  largeFileBytes?: number;
  dropAfterConsecutiveFailures?: number;
  recoverAfterConsecutiveSuccesses?: number;
}

export const DEFAULT_MAX_CONCURRENCY = 3;
export const DEFAULT_LARGE_FILE_BYTES = 50 * 1024 * 1024;

export class AdaptiveConcurrencyPolicy {
  private readonly max: number;
  private readonly largeBytes: number;
  private readonly dropAfter: number;
  private readonly recoverAfter: number;

  private limit: number;
  private consecutiveFailures = 0;
  private consecutiveSuccesses = 0;

  constructor(options: AdaptivePolicyOptions = {}) {
    this.max = options.maxConcurrency ?? DEFAULT_MAX_CONCURRENCY;
    this.largeBytes = options.largeFileBytes ?? DEFAULT_LARGE_FILE_BYTES;
    this.dropAfter = options.dropAfterConsecutiveFailures ?? 2;
    this.recoverAfter = options.recoverAfterConsecutiveSuccesses ?? 2;
    this.limit = this.max;
  }

  get concurrency(): number {
    return this.limit;
  }

  isLarge(item: PoolItemSize): boolean {
    return item.bytes > this.largeBytes;
  }

  canStart(running: readonly PoolItemSize[], next: PoolItemSize): boolean {
    if (running.length >= this.limit) return false;
    if (this.isLarge(next) && running.some((item) => this.isLarge(item))) return false;
    return true;
  }

  noteSuccess(): void {
    this.consecutiveFailures = 0;
    this.consecutiveSuccesses += 1;
    if (this.consecutiveSuccesses >= this.recoverAfter && this.limit < this.max) {
      this.limit += 1;
      this.consecutiveSuccesses = 0;
    }
  }

  noteRetryableFailure(): void {
    this.consecutiveSuccesses = 0;
    this.consecutiveFailures += 1;
    if (this.consecutiveFailures >= this.dropAfter && this.limit > 1) {
      this.limit -= 1;
      this.consecutiveFailures = 0;
    }
  }
}
