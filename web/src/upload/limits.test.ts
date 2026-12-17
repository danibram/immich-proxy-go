import { afterEach, describe, expect, it } from 'vitest';
import {
  FALLBACK_UPLOAD_LIMITS,
  isChunkedEnabled,
  readUploadLimits,
  routeUpload,
  type UploadLimits,
} from './limits';

const MB = 1024 * 1024;

function setMeta(name: string, content: string) {
  const tag = document.createElement('meta');
  tag.setAttribute('name', name);
  tag.setAttribute('content', content);
  document.head.appendChild(tag);
}

afterEach(() => {
  document.head.querySelectorAll('meta[name^="ipp-upload-"]').forEach((tag) => tag.remove());
});

describe('readUploadLimits', () => {
  it('reads the proxy-injected meta tags', () => {
    setMeta('ipp-upload-chunk-size', String(50 * MB));
    setMeta('ipp-upload-chunked-max', String(2048 * MB));
    setMeta('ipp-upload-single-max', String(100 * MB));

    expect(readUploadLimits()).toEqual({
      chunkSize: 50 * MB,
      chunkedMax: 2048 * MB,
      singleMax: 100 * MB,
    });
  });

  it('falls back to single-shot when the tags are absent', () => {
    expect(readUploadLimits()).toEqual(FALLBACK_UPLOAD_LIMITS);
    expect(isChunkedEnabled(readUploadLimits())).toBe(false);
  });

  it('ignores unparseable values', () => {
    setMeta('ipp-upload-chunked-max', 'lots');
    expect(readUploadLimits().chunkedMax).toBe(FALLBACK_UPLOAD_LIMITS.chunkedMax);
  });
});

describe('routeUpload', () => {
  const chunked: UploadLimits = { chunkSize: 50 * MB, chunkedMax: 2048 * MB, singleMax: 100 * MB };
  const singleOnly: UploadLimits = { chunkSize: 50 * MB, chunkedMax: 0, singleMax: 100 * MB };

  const cases: Array<[string, number, UploadLimits, string]> = [
    ['small file, chunking on', 3 * MB, chunked, 'single'],
    ['file exactly one chunk', 50 * MB, chunked, 'single'],
    ['file over one chunk', 50 * MB + 1, chunked, 'chunked'],
    ['big video', 800 * MB, chunked, 'chunked'],
    ['file over the chunked maximum', 2049 * MB, chunked, 'too-large'],
    ['exact chunked maximum', 100 * MB, { ...chunked, chunkedMax: 100 * MB, singleMax: 200 * MB }, 'chunked'],
    ['above chunked but below direct maximum', 150 * MB, { ...chunked, chunkedMax: 100 * MB, singleMax: 200 * MB }, 'single'],
    ['no space for multipart headers', 200 * MB, { ...chunked, chunkedMax: 100 * MB, singleMax: 200 * MB }, 'too-large'],
    ['at direct limit', 50 * MB, { ...chunked, singleMax: 50 * MB }, 'chunked'],
    ['near direct limit', 50 * MB - 100, { ...chunked, singleMax: 50 * MB }, 'chunked'],
    ['room for multipart headers', 50 * MB - 4096, { ...chunked, singleMax: 50 * MB }, 'single'],
    ['small file, chunking off', 3 * MB, singleOnly, 'single'],
    ['no room for headers, chunking off', 100 * MB - 100, singleOnly, 'too-large'],
    ['room for headers, chunking off', 100 * MB - 4096, singleOnly, 'single'],
    ['file over the single cap, chunking off', 101 * MB, singleOnly, 'too-large'],
  ];

  it.each(cases)('%s', (_name, size, limits, expected) => {
    expect(routeUpload(size, limits)).toBe(expected);
  });

  it('chunks a file that fits one chunk but exceeds the single-request cap', () => {
    const limits: UploadLimits = { chunkSize: 50 * MB, chunkedMax: 2048 * MB, singleMax: 10 * MB };
    expect(routeUpload(20 * MB, limits)).toBe('chunked');
  });

  it('treats a missing single cap as unlimited when chunking is off', () => {
    const limits: UploadLimits = { chunkSize: 50 * MB, chunkedMax: 0, singleMax: 0 };
    expect(routeUpload(5_000 * MB, limits)).toBe('single');
  });
});
