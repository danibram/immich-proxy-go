import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  api,
  openShareApi,
  ApiError,
  isRetryableUploadError,
  PasswordRequiredError,
  UploadStalledError,
} from './client';

describe('ApiClient', () => {
  const mockFetch = vi.fn<typeof fetch>();

  beforeEach(() => {
    vi.stubGlobal('fetch', mockFetch);
    openShareApi('test-key');
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetAllMocks();
  });

  it('keeps a ZIP job on its original link when the visitor opens another', async () => {
    const client = openShareApi('old');
    mockFetch.mockImplementationOnce(async () => {
      openShareApi('new', 's');
      return Response.json({ jobId: 'job' });
    }).mockResolvedValueOnce(Response.json({ status: 'ready', total: 2 }));
    await expect(client.downloadAsZip(['a','b'])).resolves.toBe('/share/old/api/download/jobs/job/file');
    expect(mockFetch.mock.calls[1][0]).toBe('/share/old/api/download/jobs/job');
  });

  it('reports ZIP bytes while the response is still open', async () => {
    let finishDownload = () => {};
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        controller.enqueue(Uint8Array.of(1, 2));
        finishDownload = () => {
          controller.enqueue(Uint8Array.of(3, 4));
          controller.close();
        };
      },
    });
    mockFetch.mockResolvedValueOnce(new Response(body, {
      headers: { 'Content-Length': '4', 'Content-Type': 'application/zip' },
    }));
    const onProgress = vi.fn();
    const download = api.fetchDownload('/album.zip', onProgress);
    try {
      await vi.waitFor(() => expect(onProgress).toHaveBeenCalledWith(2, 4), { timeout: 250 });
    } finally {
      finishDownload();
      await download;
    }
    expect(onProgress).toHaveBeenLastCalledWith(4, 4);
    expect((await download).blob.size).toBe(4);
  });

  describe('checkUploads', () => {
    it('posts checksums to /upload-check and returns the results', async () => {
      const results = [
        { name: 'a.jpg', checksum: 'a'.repeat(40), exists: true, assetId: 'asset-1' },
        { name: 'b.jpg', checksum: 'b'.repeat(40), exists: false },
      ];
      mockFetch.mockResolvedValueOnce(Response.json({ results }));

      const files = [
        { name: 'a.jpg', checksum: 'a'.repeat(40) },
        { name: 'b.jpg', checksum: 'b'.repeat(40) },
      ];
      await expect(api.checkUploads(files)).resolves.toEqual(results);
      expect(mockFetch).toHaveBeenCalledWith(
        '/share/test-key/api/upload-check',
        expect.objectContaining({
          method: 'POST',
          credentials: 'include',
          body: JSON.stringify({ files }),
        })
      );
    });

    it('returns an empty list when the server omits results', async () => {
      mockFetch.mockResolvedValueOnce(Response.json({}));
      await expect(api.checkUploads([])).resolves.toEqual([]);
    });
  });

  describe('checkShareAccess', () => {
    const signal = new AbortController().signal;
    it('reads the same access fields from a compact response or a full link', async () => {
      for (const body of [{ id: 'album', expiresAt: null }, { id: 'album', expiresAt: null, assets: [] }]) {
        mockFetch.mockResolvedValueOnce(Response.json(body));
        await expect(api.checkShareAccess(signal)).resolves.toEqual({ id: 'album', expiresAt: null });
      }
    });

    it.each([null, {}, { id: '', expiresAt: null }, { id: 'album', expiresAt: false },
      { id: 'album', expiresAt: 'invalid' }])('rejects malformed access data %#', async body => {
      mockFetch.mockResolvedValueOnce(Response.json(body));
      await expect(api.checkShareAccess(signal)).rejects.toThrow('Invalid share access response');
    });
  });

  describe('getSharedLink', () => {
    it('should fetch shared link successfully', async () => {
      const mockLink = {
        id: 'link-123',
        key: 'test-key',
        type: 'ALBUM',
        allowDownload: true,
        album: { id: 'album-123', albumName: 'Test Album' },
      };

      mockFetch.mockResolvedValueOnce(Response.json(mockLink));

      const result = await api.getSharedLink();

      expect(result).toEqual(mockLink);
      expect(mockFetch).toHaveBeenCalledWith(
        '/share/test-key/api/shared-links/me',
        expect.objectContaining({
          credentials: 'include',
        })
      );
    });

    it('should throw PasswordRequiredError on 401 with passwordRequired', async () => {
      mockFetch.mockResolvedValueOnce(new Response(JSON.stringify({ passwordRequired: true }), { status: 401 }));

      await expect(api.getSharedLink()).rejects.toThrow(PasswordRequiredError);
    });

    it('should throw ApiError on other errors', async () => {
      mockFetch.mockResolvedValueOnce(new Response('Internal server error', { status: 500 }));

      await expect(api.getSharedLink()).rejects.toThrow(ApiError);
    });
  });

  describe('validatePassword', () => {
    it('should validate password successfully', async () => {
      mockFetch.mockResolvedValueOnce(Response.json({ valid: true }));

      const result = await api.validatePassword('secret123');

      expect(result).toBe(true);
      expect(mockFetch).toHaveBeenCalledWith(
        '/share/test-key/api/shared-links/me/password',
        expect.objectContaining({
          method: 'POST',
          body: JSON.stringify({ password: 'secret123' }),
        })
      );
    });

    it('should throw ApiError on invalid password', async () => {
      mockFetch.mockResolvedValueOnce(new Response('Invalid password', { status: 401 }));

      await expect(api.validatePassword('wrong')).rejects.toThrow(ApiError);
    });
  });

  describe('URL generators', () => {
    beforeEach(() => {
      openShareApi('my-share-key');
    });

    it('should generate correct thumbnail URL', () => {
      const url = api.getThumbnailUrl('asset-123');
      expect(url).toBe('/share/my-share-key/api/assets/asset-123/thumbnail.webp?size=thumbnail');
    });

    it('should generate correct preview URL', () => {
      const url = api.getThumbnailUrl('asset-123', 'preview');
      expect(url).toBe('/share/my-share-key/api/assets/asset-123/thumbnail.jpg?size=preview');
    });

    it('should generate correct fullsize URL', () => {
      const url = api.getThumbnailUrl('asset-123', 'fullsize');
      expect(url).toBe('/share/my-share-key/api/assets/asset-123/thumbnail.jpg?size=fullsize');
    });

    it('should generate correct original URL', () => {
      const url = api.getOriginalUrl('asset-123');
      expect(url).toBe('/share/my-share-key/api/assets/asset-123/original');
    });

    it('should generate correct video URL', () => {
      const url = api.getVideoUrl('asset-123');
      expect(url).toBe('/share/my-share-key/api/assets/asset-123/video/playback');
    });
  });
});

class MockXHREmitter {
  private listeners: Record<string, Array<(e: unknown) => void>> = {};
  addEventListener(type: string, fn: (e: unknown) => void) {
    (this.listeners[type] ??= []).push(fn);
  }
  emit(type: string, event: unknown = {}) {
    for (const fn of this.listeners[type] ?? []) fn(event);
  }
}

class MockXHR extends MockXHREmitter {
  static instances: MockXHR[] = [];
  upload = new MockXHREmitter();
  status = 0;
  responseText = '';
  timeout = 0;
  withCredentials = false;
  method = '';
  url = '';
  sent = false;
  abortCalls = 0;
  requestHeaders: Record<string, string> = {};

  constructor() {
    super();
    MockXHR.instances.push(this);
  }

  setRequestHeader(name: string, value: string) {
    this.requestHeaders[name.toLowerCase()] = value;
  }

  open(method: string, url: string) {
    this.method = method;
    this.url = url;
  }

  send(_body?: unknown) {
    this.sent = true;
  }

  abort() {
    this.abortCalls += 1;
    this.emit('abort');
  }

  respond(status: number, body: string) {
    this.status = status;
    this.responseText = body;
    this.emit('load');
  }

  progress(loaded: number, total: number) {
    this.upload.emit('progress', { lengthComputable: true, loaded, total });
  }
}

describe('upload retry classification', () => {
  it('treats stalls, network errors, 5xx and 429 as retryable', () => {
    expect(isRetryableUploadError(new UploadStalledError('no progress'))).toBe(true);
    expect(isRetryableUploadError(new ApiError(0, 'Network error'))).toBe(true);
    expect(isRetryableUploadError(new ApiError(429, 'Too many requests'))).toBe(true);
    expect(isRetryableUploadError(new ApiError(500, 'Internal error'))).toBe(true);
    expect(isRetryableUploadError(new ApiError(503, 'Unavailable'))).toBe(true);
  });

  it('treats 4xx (except 429) and unknown errors as permanent', () => {
    expect(isRetryableUploadError(new ApiError(413, 'Too large'))).toBe(false);
    expect(isRetryableUploadError(new ApiError(415, 'Unsupported'))).toBe(false);
    expect(isRetryableUploadError(new ApiError(400, 'Bad request'))).toBe(false);
    expect(isRetryableUploadError(new ApiError(401, 'Unauthorized'))).toBe(false);
    expect(isRetryableUploadError(new Error('anything else'))).toBe(false);
  });
});

describe('uploadAsset (single attempt)', () => {
  beforeEach(() => {
    MockXHR.instances = [];
    vi.stubGlobal('XMLHttpRequest', MockXHR);
    vi.useFakeTimers();
    openShareApi('test-key');
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  function makeFile() {
    return new File(['data'], 'photo.jpg', { type: 'image/jpeg' });
  }

  it('resolves on a 2xx response and reports progress', async () => {
    const onProgress = vi.fn();
    const promise = api.uploadAsset(makeFile(), { onProgress });
    const xhr = MockXHR.instances[0];

    expect(xhr.method).toBe('POST');
    expect(xhr.url).toBe('/share/test-key/api/assets');
    expect(xhr.timeout).toBe(600_000);

    xhr.progress(50, 100);
    xhr.respond(201, JSON.stringify({ id: 'asset-1' }));

    await expect(promise).resolves.toEqual({ id: 'asset-1' });
    expect(onProgress).toHaveBeenCalledWith(50);
  });

  it('rejects with ApiError on a 4xx response', async () => {
    const promise = api.uploadAsset(makeFile());
    MockXHR.instances[0].respond(413, 'File too large');

    await expect(promise).rejects.toMatchObject({ name: 'ApiError', status: 413 });
  });

  it('sends x-immich-checksum when a checksum is provided', async () => {
    const promise = api.uploadAsset(makeFile(), { checksum: 'a'.repeat(40) });
    const xhr = MockXHR.instances[0];

    expect(xhr.requestHeaders['x-immich-checksum']).toBe('a'.repeat(40));
    xhr.respond(201, JSON.stringify({ id: 'asset-1', status: 'created' }));
    await expect(promise).resolves.toEqual({ id: 'asset-1', status: 'created' });
  });

  it('sends no checksum header when none is provided', async () => {
    const promise = api.uploadAsset(makeFile());
    const xhr = MockXHR.instances[0];

    expect(xhr.requestHeaders['x-immich-checksum']).toBeUndefined();
    xhr.respond(201, JSON.stringify({ id: 'asset-1' }));
    await promise;
  });

  it('passes the duplicate short-circuit response through as a success', async () => {
    const promise = api.uploadAsset(makeFile(), { checksum: 'b'.repeat(40) });
    MockXHR.instances[0].respond(200, JSON.stringify({ id: 'asset-dup', status: 'duplicate' }));

    await expect(promise).resolves.toEqual({ id: 'asset-dup', status: 'duplicate' });
  });

  it('waits for Immich after sending a single completing chunk', async () => {
    const onBodySent = vi.fn();
    const result = api.uploadChunk({ uploadId: 'upload-1', start: 0, total: 3, chunk: new Blob(['abc']), onBodySent });
    const xhr = MockXHR.instances[0];
    expect(xhr.requestHeaders['content-range']).toBe('bytes 0-2/3');
    expect(xhr.timeout).toBe(900_000);
    xhr.upload.emit('load');
    await vi.advanceTimersByTimeAsync(60_000);
    expect(onBodySent).toHaveBeenCalledOnce();
    expect(xhr.abortCalls).toBe(0);
    xhr.respond(201, JSON.stringify({ id: 'asset' }));
    await expect(result).resolves.toEqual({ id: 'asset' });
  });

  it('aborts via the watchdog when no progress arrives for 30s', async () => {
    const promise = api.uploadAsset(makeFile());
    const xhr = MockXHR.instances[0];
    const result = expect(promise).rejects.toBeInstanceOf(UploadStalledError);

    await vi.advanceTimersByTimeAsync(29_999);
    expect(xhr.abortCalls).toBe(0);

    await vi.advanceTimersByTimeAsync(1);
    expect(xhr.abortCalls).toBe(1);
    await result;
  });

  it('resets the watchdog on every progress event', async () => {
    const promise = api.uploadAsset(makeFile());
    const xhr = MockXHR.instances[0];
    const result = expect(promise).rejects.toBeInstanceOf(UploadStalledError);

    await vi.advanceTimersByTimeAsync(29_000);
    xhr.progress(10, 100);
    await vi.advanceTimersByTimeAsync(29_999);
    expect(xhr.abortCalls).toBe(0);

    await vi.advanceTimersByTimeAsync(1);
    expect(xhr.abortCalls).toBe(1);
    await result;
  });

  it('maps the absolute timeout to a retryable stall error', async () => {
    const promise = api.uploadAsset(makeFile());
    const result = expect(promise).rejects.toBeInstanceOf(UploadStalledError);
    MockXHR.instances[0].emit('timeout');
    await result;
  });

  it('maps network errors to a retryable status-0 ApiError', async () => {
    const promise = api.uploadAsset(makeFile());
    const result = expect(promise).rejects.toMatchObject({ name: 'ApiError', status: 0 });
    MockXHR.instances[0].emit('error');
    await result;
  });
});

describe('Error classes', () => {
  it('ApiError should have correct properties', () => {
    const error = new ApiError(404, 'Not found');
    expect(error.status).toBe(404);
    expect(error.body).toBe('Not found');
    expect(error.name).toBe('ApiError');
    expect(error.message).toBe('API Error 404: Not found');
  });

  it('PasswordRequiredError should have correct properties', () => {
    const error = new PasswordRequiredError();
    expect(error.name).toBe('PasswordRequiredError');
    expect(error.message).toBe('Password required');
  });
});
