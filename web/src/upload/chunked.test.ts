import { describe, expect, it, vi } from 'vitest';
import { ApiError, isRetryableUploadError, UploadStalledError } from '~/api/client';
import {
  createChunkedUploader,
  createUploadRouter,
  type ChunkedUploadDeps,
} from './chunked';
import { chunkEndExclusive, completesUpload, type ChunkUploadRequest, type UploadResult } from './protocol';
import type { UploadLimits } from './limits';

const MB = 1024 * 1024;

interface FakeFile extends File {
  slices: Array<{ start: number; end: number }>;
}

function fakeFile(size: number, name = 'clip.mp4'): FakeFile {
  const slices: Array<{ start: number; end: number }> = [];
  return {
    name,
    size,
    type: 'video/mp4',
    lastModified: Date.UTC(2026, 7, 22, 10, 0, 0),
    slices,
    slice: (start: number, end: number) => {
      slices.push({ start, end });
      return { size: end - start } as Blob;
    },
  } as unknown as FakeFile;
}

function makeDeps(overrides: Partial<ChunkedUploadDeps> = {}): ChunkedUploadDeps {
  return {
    chunkSize: 4,
    uploadChunk: vi.fn(
      async (request: ChunkUploadRequest): Promise<UploadResult | undefined> =>
        completesUpload(request) ? { id: 'asset-1', status: 'created' } : undefined
    ),
    abort: vi.fn(async () => undefined),
    isRetryable: isRetryableUploadError,
    newUploadId: () => 'up-fixed-000001',
    retryDelaysMs: [1, 2],
    sleep: vi.fn(async (_ms: number) => undefined),
    ...overrides,
  };
}

describe('createChunkedUploader', () => {
  it('slices the file, sends every chunk in order and returns the final result', async () => {
    const requests: ChunkUploadRequest[] = [];
    const deps = makeDeps({
      uploadChunk: vi.fn(async (request: ChunkUploadRequest) => {
        requests.push(request);
        return completesUpload(request) ? { id: 'asset-1', status: 'created' } : undefined;
      }),
    });
    const upload = createChunkedUploader(deps);
    const file = fakeFile(10);
    const progress: number[] = [];

    const outcome = await upload(file, {
      checksum: 'a'.repeat(40),
      onProgress: (percent) => progress.push(percent),
    });

    expect(outcome).toEqual({ id: 'asset-1', status: 'created' });
    expect(file.slices).toEqual([
      { start: 0, end: 4 },
      { start: 4, end: 8 },
      { start: 8, end: 10 },
    ]);
    expect(requests.map((r) => [r.start, chunkEndExclusive(r) - 1, r.total])).toEqual([
      [0, 3, 10],
      [4, 7, 10],
      [8, 9, 10],
    ]);
    expect(requests.every((r) => r.uploadId === 'up-fixed-000001')).toBe(true);
    expect(requests[0].meta).toEqual({
      name: 'clip.mp4',
      contentType: 'video/mp4',
      fileCreatedAt: '2026-08-22T10:00:00.000Z',
      fileModifiedAt: '2026-08-22T10:00:00.000Z',
      checksum: 'a'.repeat(40),
    });
    expect(requests[1].meta).toBeUndefined();
    expect(requests[2].meta).toBeUndefined();
    expect(completesUpload(requests[2])).toBe(true);
    expect(deps.abort).not.toHaveBeenCalled();
    expect(Math.max(...progress)).toBeLessThanOrEqual(99);
  });

  it('reports completed plus in-flight bytes, capped below 100, then processing', async () => {
    const deps = makeDeps({
      chunkSize: 50 * MB,
      uploadChunk: vi.fn(async (request: ChunkUploadRequest) => {
        request.onProgress?.(25 * MB);
        request.onProgress?.(50 * MB);
        request.onBodySent?.();
        return completesUpload(request) ? { id: 'asset-1', status: 'created' } : undefined;
      }),
    });
    const upload = createChunkedUploader(deps);
    const progress: number[] = [];

    const onForwarding = vi.fn();
    await upload(fakeFile(100 * MB), { onProgress: (percent) => progress.push(percent), onForwarding });
    expect(onForwarding).toHaveBeenCalledOnce();

    expect(progress).toEqual([0, 25, 50, 50, 75, 99]);
    expect(Math.max(...progress.slice(0, -1))).toBeLessThanOrEqual(99);
  });

  it('retries a chunk on a retryable failure without restarting the file', async () => {
    let attempts = 0;
    const deps = makeDeps({
      uploadChunk: vi.fn(async (request: ChunkUploadRequest) => {
        if (request.start === 4 && attempts++ === 0) throw new UploadStalledError('no progress');
        return completesUpload(request) ? { id: 'asset-1', status: 'created' } : undefined;
      }),
    });
    const upload = createChunkedUploader(deps);

    await upload(fakeFile(10), { onProgress: () => {} });

    expect(deps.uploadChunk).toHaveBeenCalledTimes(4);
    expect(deps.sleep).toHaveBeenCalledWith(1);
    expect(deps.abort).not.toHaveBeenCalled();
  });

  it('gives up after the retry budget, aborts the upload and rethrows', async () => {
    const deps = makeDeps({
      uploadChunk: vi.fn(async () => {
        throw new ApiError(500, 'upstream boom');
      }),
    });
    const upload = createChunkedUploader(deps);

    await expect(upload(fakeFile(10), { onProgress: () => {} })).rejects.toThrow(ApiError);
    expect(deps.uploadChunk).toHaveBeenCalledTimes(3);
    expect(deps.abort).toHaveBeenCalledWith('up-fixed-000001');
  });

  it('does not retry a permanent status and lets the queue classify it', async () => {
    const deps = makeDeps({
      uploadChunk: vi.fn(async () => {
        throw new ApiError(413, 'too large');
      }),
    });
    const upload = createChunkedUploader(deps);

    await expect(upload(fakeFile(10), { onProgress: () => {} })).rejects.toMatchObject({
      status: 413,
    });
    expect(deps.uploadChunk).toHaveBeenCalledOnce();
    expect(deps.sleep).not.toHaveBeenCalled();
    expect(deps.abort).toHaveBeenCalledWith('up-fixed-000001');
  });

  it('aborts the upload when the final chunk (the forward) fails', async () => {
    const deps = makeDeps({
      uploadChunk: vi.fn(async (request: ChunkUploadRequest) => {
        if (completesUpload(request)) throw new ApiError(422, 'checksum mismatch');
        return undefined;
      }),
    });
    const upload = createChunkedUploader(deps);

    await expect(upload(fakeFile(10), { onProgress: () => {} })).rejects.toMatchObject({
      status: 422,
    });
    expect(deps.abort).toHaveBeenCalledWith('up-fixed-000001');
  });

  it('aborts on a first-chunk failure too (best-effort cleanup on every outcome)', async () => {
    const deps = makeDeps({
      uploadChunk: vi.fn(async () => {
        throw new ApiError(429, 'too many uploads');
      }),
    });
    const upload = createChunkedUploader(deps);

    await expect(upload(fakeFile(10), { onProgress: () => {} })).rejects.toMatchObject({
      status: 429,
    });
    expect(deps.abort).toHaveBeenCalledWith('up-fixed-000001');
  });
});

describe('createUploadRouter', () => {
  const limits: UploadLimits = { chunkSize: 50 * MB, chunkedMax: 2048 * MB, singleMax: 100 * MB };
  const outcome = { id: 'asset-1' };

  function router(overrides: Partial<UploadLimits> = {}) {
    const single = vi.fn(async () => outcome);
    const chunked = vi.fn(async () => outcome);
    const route = createUploadRouter({ limits: { ...limits, ...overrides }, single, chunked });
    return { route, single, chunked };
  }

  it('sends a small file through the single-request path', async () => {
    const { route, single, chunked } = router();
    await route(fakeFile(3 * MB), { onProgress: () => {} });
    expect(single).toHaveBeenCalledOnce();
    expect(chunked).not.toHaveBeenCalled();
  });

  it('sends a file above the chunk size through the chunked path', async () => {
    const { route, single, chunked } = router();
    await route(fakeFile(600 * MB), { onProgress: () => {} });
    expect(chunked).toHaveBeenCalledOnce();
    expect(single).not.toHaveBeenCalled();
  });

  it('fails a file above the chunked maximum as 413 without touching the network', async () => {
    const { route, single, chunked } = router();
    await expect(route(fakeFile(3_000 * MB), { onProgress: () => {} })).rejects.toMatchObject({
      status: 413,
    });
    expect(single).not.toHaveBeenCalled();
    expect(chunked).not.toHaveBeenCalled();
  });

  it('fails a file above the single cap as 413 when chunking is off', async () => {
    const { route, single, chunked } = router({ chunkedMax: 0 });
    await expect(route(fakeFile(200 * MB), { onProgress: () => {} })).rejects.toMatchObject({
      status: 413,
    });
    expect(single).not.toHaveBeenCalled();
    expect(chunked).not.toHaveBeenCalled();
  });
});
