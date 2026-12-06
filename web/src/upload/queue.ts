import type { UploadOptions, UploadResult } from './protocol';
import { AdaptiveConcurrencyPolicy } from './pool';

export type UploadItemStatus =
  | 'pending'
  | 'hashing'
  | 'checking'
  | 'queued'
  | 'uploading'
  | 'done'
  | 'duplicate'
  | 'failed';

export type UploadFailureKind = 'too-large' | 'error';

export interface UploadFailure {
  kind: UploadFailureKind;
  detail?: string;
}

export const isTerminal = (status: UploadItemStatus): boolean =>
  status === 'done' || status === 'duplicate' || status === 'failed';

export const isFailed = (status: UploadItemStatus): boolean => status === 'failed';

export interface UploadQueueItem {
  id: number;
  file: File;
  status: UploadItemStatus;
  progress: number;
  checksum?: string;
  failureKind?: UploadFailureKind;
  failureDetail?: string;
  forwarding?: boolean;
  attempt?: number;
  maxAttempts?: number;
  assetId?: string;
}

export interface UploadQueueSummary {
  done: number;
  duplicates: number;
  failed: number;
}

export interface UploadQueueDeps {
  hashFile(file: File): Promise<string>;
  checkExisting(
    files: Array<{ name: string; checksum: string }>
  ): Promise<Map<string, { exists: boolean; assetId?: string }>>;
  uploadFile(file: File, options: UploadOptions): Promise<UploadResult>;
  classifyFailure(error: unknown): UploadFailure;
  isRetryable(error: unknown): boolean;
  retryDelaysMs?: () => number[];
  isOnline?: () => boolean;
  onChange?: (items: UploadQueueItem[]) => void;
  onSettled?: (summary: UploadQueueSummary) => void;
  onRetryScheduled?: (attempt: number, maxAttempts: number) => void;
  policy?: AdaptiveConcurrencyPolicy;
}

const ACTIVE_STATUSES: ReadonlySet<UploadItemStatus> = new Set([
  'pending',
  'hashing',
  'checking',
  'queued',
  'uploading',
]);

export class UploadQueue {
  private items: UploadQueueItem[] = [];
  private nextId = 1;
  private paused = false;
  private disposed = false;
  private hadActivity = false;
  private readonly policy: AdaptiveConcurrencyPolicy;

  constructor(private readonly deps: UploadQueueDeps) {
    this.policy = deps.policy ?? new AdaptiveConcurrencyPolicy();
  }

  get isPaused(): boolean {
    return this.paused;
  }

  snapshot(): UploadQueueItem[] {
    return this.items.map((item) => ({ ...item }));
  }

  isActive(): boolean {
    return this.items.some((item) => ACTIVE_STATUSES.has(item.status));
  }

  isUploadingAny(): boolean {
    return this.items.some((item) => item.status === 'uploading');
  }

  addFiles(files: File[]): UploadQueueItem[] {
    if (this.disposed || files.length === 0) return [];
    const batch = files.map((file) => {
      const item: UploadQueueItem = {
        id: this.nextId++,
        file,
        status: 'pending',
        progress: 0,
      };
      this.items.push(item);
      return item;
    });
    this.hadActivity = true;
    this.emit();
    void this.processBatch(batch.map((item) => item.id));
    return batch.map((item) => ({ ...item }));
  }

  pause(): void {
    this.paused = true;
    this.emit();
  }

  resume(): void {
    if (!this.paused) return;
    this.paused = false;
    this.emit();
    this.pump();
  }

  retryFailed(): number {
    let requeued = 0;
    for (const item of this.items) {
      if (isFailed(item.status)) {
        this.park(item);
        requeued += 1;
      }
    }
    if (requeued > 0) {
      this.hadActivity = true;
      this.emit();
      this.pump();
    }
    return requeued;
  }

  remove(id: number): UploadQueueItem | undefined {
    const index = this.items.findIndex((item) => item.id === id);
    if (index === -1 || this.items[index].status === 'uploading') return undefined;
    const [removed] = this.items.splice(index, 1);
    this.emit();
    return removed;
  }

  clearCompleted(): UploadQueueItem[] {
    const cleared = this.items.filter(
      (item) => item.status === 'done' || item.status === 'duplicate'
    );
    this.items = this.items.filter(
      (item) => item.status !== 'done' && item.status !== 'duplicate'
    );
    this.emit();
    return cleared;
  }

  reset(): UploadQueueItem[] {
    const all = this.items;
    this.items = [];
    this.hadActivity = false;
    this.emit();
    return all;
  }

  dispose(): void {
    this.disposed = true;
    this.items = [];
  }

  summary(): UploadQueueSummary {
    return {
      done: this.items.filter((item) => item.status === 'done').length,
      duplicates: this.items.filter((item) => item.status === 'duplicate').length,
      failed: this.items.filter((item) => isFailed(item.status)).length,
    };
  }

  private async processBatch(ids: number[]): Promise<void> {
    const batchSize = 8;
    for (let offset = 0; offset < ids.length && !this.disposed; offset += batchSize) {
      await this.prepareUploads(ids.slice(offset, offset + batchSize));
    }
  }

  private async prepareUploads(ids: number[]): Promise<void> {
    for (const id of ids) {
      const item = this.find(id);
      if (!item || item.status !== 'pending') continue;
      item.status = 'hashing';
      this.emit();
      try {
        item.checksum = await this.deps.hashFile(item.file);
      } catch {
        item.checksum = undefined;
      }
      if (this.disposed) return;
    }

    const batch = ids
      .map((id) => this.find(id))
      .filter((item): item is UploadQueueItem => item !== undefined && item.status === 'hashing');
    const withChecksum = batch.filter((item) => item.checksum);

    if (withChecksum.length > 0) {
      for (const item of withChecksum) {
        item.status = 'checking';
      }
      this.emit();
      try {
        const existing = await this.deps.checkExisting(
          withChecksum.map((item) => ({ name: item.file.name, checksum: item.checksum! }))
        );
        for (const item of withChecksum) {
          const verdict = existing.get(item.checksum!);
          if (verdict?.exists) {
            item.status = 'duplicate';
            item.progress = 100;
            item.assetId = verdict.assetId;
          }
        }
      } catch {
      }
    }

    if (this.disposed) return;
    for (const item of batch) {
      if (item.status === 'hashing' || item.status === 'checking') {
        item.status = 'queued';
      }
    }
    this.emit();
    this.pump();
    this.maybeSettle();
  }

  private pump(): void {
    if (this.paused || this.disposed) return;

    const running = this.items.filter((item) => item.status === 'uploading');
    for (const item of this.items) {
      if (running.length >= this.policy.concurrency) break;
      if (item.status !== 'queued') continue;
      if (!this.policy.canStart(running.map((i) => ({ bytes: i.file.size })), { bytes: item.file.size })) {
        continue;
      }
      running.push(item);
      void this.runUpload(item);
    }
  }

  private park(item: UploadQueueItem): void {
    item.status = 'queued';
    item.progress = 0;
    item.forwarding = false;
    item.failureKind = undefined;
    item.failureDetail = undefined;
    item.attempt = undefined;
    item.maxAttempts = undefined;
  }

  private async runUpload(item: UploadQueueItem): Promise<void> {
    const delays = this.deps.retryDelaysMs?.() ?? [];
    const maxAttempts = delays.length + 1;
    item.status = 'uploading';
    item.progress = 0;
    item.forwarding = false;
    item.failureKind = undefined;
    item.failureDetail = undefined;
    item.attempt = 1;
    item.maxAttempts = maxAttempts;
    this.emit();

    for (let attempt = 1; ; attempt++) {
      try {
        const outcome = await this.deps.uploadFile(item.file, {
          checksum: item.checksum,
          onForwarding: () => {
            item.forwarding = true;
            item.progress = 100;
            this.emit();
          },
          onProgress: (percent) => {
            item.forwarding = false;
            item.progress = percent;
            this.emit();
          },
        });
        this.policy.noteSuccess();
        item.assetId = outcome.id;
        item.progress = 100;
        item.status = outcome.status === 'duplicate' ? 'duplicate' : 'done';
        break;
      } catch (error) {
        if (this.deps.isOnline && !this.deps.isOnline()) {
          this.park(item);
          break;
        }
        const retryable = this.deps.isRetryable(error);
        if (retryable) {
          this.policy.noteRetryableFailure();
        }
        if (retryable && attempt < maxAttempts) {
          item.attempt = attempt + 1;
          item.forwarding = false;
          item.progress = 0;
          this.deps.onRetryScheduled?.(attempt + 1, maxAttempts);
          this.emit();
          await new Promise((resolve) => setTimeout(resolve, delays[attempt - 1]));
          if (this.disposed) return;
          if (this.paused) {
            this.park(item);
            break;
          }
          continue;
        }
        const failure = this.deps.classifyFailure(error);
        item.status = 'failed';
        item.failureKind = failure.kind;
        item.failureDetail = failure.detail;
        break;
      }
    }

    this.emit();
    this.pump();
    this.maybeSettle();
  }

  private maybeSettle(): void {
    if (!this.hadActivity || this.isActive() || this.disposed) return;
    this.hadActivity = false;
    this.deps.onSettled?.(this.summary());
  }

  private find(id: number): UploadQueueItem | undefined {
    return this.items.find((item) => item.id === id);
  }

  private emit(): void {
    if (this.disposed) return;
    this.deps.onChange?.(this.snapshot());
  }
}
