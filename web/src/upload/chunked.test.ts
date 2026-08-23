import { describe, expect, it, vi } from 'vitest';
import { ApiError, isRetryableUploadError, UploadStalledError } from '~/api/client';
import {
  createChunkedUploader,
  createUploadRouter,
  UPLOAD_PROCESSING_PROGRESS,
  type ChunkedUploadDeps,
} from './chunked';
import type { UploadLimits } from './limits';

const MB = 1024 * 1024;

interface FakeFile extends File {
  slices: Array<{ start: number; end: number }>;
}

// A File stand-in: the real one would allocate the bytes, and these tests
// exercise multi-hundred-megabyte files.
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

function makeDeps(overrides: Partial<ChunkedUploadDeps> = {}) {
  return {
    createSession: vi.fn(async () => ({ sessionId: 'sess-1', chunkSize: 4, totalChunks: 3 })),
    uploadChunk: vi.fn(
      async (
        _sessionId: string,
        _index: number,
        _chunk: Blob,
        _onProgress?: (loaded: number) => void
      ): Promise<void> => undefined
    ),
    complete: vi.fn(async () => ({ id: 'asset-1', status: 'created' })),
    abort: vi.fn(async () => undefined),
    isRetryable: isRetryableUploadError,
    retryDelaysMs: [1, 2],
    sleep: vi.fn(async (_ms: number) => undefined),
    ...overrides,
  };
}

describe('createChunkedUploader', () => {
  it('slices the file, sends every chunk in order and completes', async () => {
    const sentIndexes: number[] = [];
    const deps = makeDeps({
      uploadChunk: async (_sessionId, index) => {
        sentIndexes.push(index);
      },
    });
    const upload = createChunkedUploader(deps);
    const file = fakeFile(10);
    const progress: number[] = [];

    const outcome = await upload(file, {
      checksum: 'a'.repeat(40),
      onProgress: (percent) => progress.push(percent),
    });

    expect(outcome).toEqual({ id: 'asset-1', status: 'created' });
    expect(deps.createSession).toHaveBeenCalledWith({
      name: 'clip.mp4',
      size: 10,
      contentType: 'video/mp4',
      fileCreatedAt: '2026-08-22T10:00:00.000Z',
      fileModifiedAt: '2026-08-22T10:00:00.000Z',
      checksum: 'a'.repeat(40),
    });
    expect(file.slices).toEqual([
      { start: 0, end: 4 },
      { start: 4, end: 8 },
      { start: 8, end: 10 },
    ]);
    expect(sentIndexes).toEqual([0, 1, 2]);
    expect(deps.complete).toHaveBeenCalledWith('sess-1');
    expect(deps.abort).not.toHaveBeenCalled();
    expect(progress.at(-1)).toBe(UPLOAD_PROCESSING_PROGRESS);
  });

  it('reports completed plus in-flight bytes, capped below 100', async () => {
    const deps = makeDeps({
      createSession: vi.fn(async () => ({
        sessionId: 'sess-1',
        chunkSize: 50 * MB,
        totalChunks: 2,
      })),
      uploadChunk: vi.fn(async (_id, _index, _chunk, onProgress) => {
        onProgress?.(25 * MB);
        onProgress?.(50 * MB);
      }),
    });
    const upload = createChunkedUploader(deps);
    const progress: number[] = [];

    await upload(fakeFile(100 * MB), { onProgress: (percent) => progress.push(percent) });

    // 0 → 25 → 50 (chunk 0 done) → 75 → 100-capped-to-99 → 99 → processing
    expect(progress).toEqual([0, 25, 50, 50, 75, 99, 99, UPLOAD_PROCESSING_PROGRESS]);
    expect(Math.max(...progress.slice(0, -1))).toBeLessThanOrEqual(99);
  });

  it('retries a chunk on a retryable failure without restarting the file', async () => {
    let attempts = 0;
    const deps = makeDeps({
      uploadChunk: vi.fn(async (_id, index) => {
        if (index === 1 && attempts++ === 0) throw new UploadStalledError('no progress');
      }),
    });
    const upload = createChunkedUploader(deps);

    await upload(fakeFile(10), { onProgress: () => {} });

    expect(deps.uploadChunk).toHaveBeenCalledTimes(4); // 0, 1 (failed), 1, 2
    expect(deps.sleep).toHaveBeenCalledWith(1);
    expect(deps.abort).not.toHaveBeenCalled();
    expect(deps.complete).toHaveBeenCalledOnce();
  });

  it('gives up after the retry budget, aborts the session and rethrows', async () => {
    const deps = makeDeps({
      uploadChunk: vi.fn(async () => {
        throw new ApiError(500, 'upstream boom');
      }),
    });
    const upload = createChunkedUploader(deps);

    await expect(upload(fakeFile(10), { onProgress: () => {} })).rejects.toThrow(ApiError);
    // One initial attempt plus one per configured delay.
    expect(deps.uploadChunk).toHaveBeenCalledTimes(3);
    expect(deps.abort).toHaveBeenCalledWith('sess-1');
    expect(deps.complete).not.toHaveBeenCalled();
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
    expect(deps.abort).toHaveBeenCalledWith('sess-1');
  });

  it('aborts the session when completion fails', async () => {
    const deps = makeDeps({
      complete: vi.fn(async () => {
        throw new ApiError(422, 'checksum mismatch');
      }),
    });
    const upload = createChunkedUploader(deps);

    await expect(upload(fakeFile(10), { onProgress: () => {} })).rejects.toMatchObject({
      status: 422,
    });
    expect(deps.abort).toHaveBeenCalledWith('sess-1');
  });

  it('never aborts a session it failed to create', async () => {
    const deps = makeDeps({
      createSession: vi.fn(async () => {
        throw new ApiError(429, 'too many sessions');
      }),
    });
    const upload = createChunkedUploader(deps);

    await expect(upload(fakeFile(10), { onProgress: () => {} })).rejects.toMatchObject({
      status: 429,
    });
    expect(deps.abort).not.toHaveBeenCalled();
    expect(deps.uploadChunk).not.toHaveBeenCalled();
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
