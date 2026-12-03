import { metaNumber } from '~/utils/meta';

export interface UploadLimits {
  chunkSize: number;
  chunkedMax: number;
  singleMax: number;
}

export type UploadRoute = 'single' | 'chunked' | 'too-large';

export const FALLBACK_UPLOAD_LIMITS: UploadLimits = {
  chunkSize: 50 * 1024 * 1024,
  chunkedMax: 0,
  singleMax: 0,
};

export function readUploadLimits(): UploadLimits {
  if (typeof document === 'undefined') return FALLBACK_UPLOAD_LIMITS;
  return {
    chunkSize: metaNumber('ipp-upload-chunk-size') ?? FALLBACK_UPLOAD_LIMITS.chunkSize,
    chunkedMax: metaNumber('ipp-upload-chunked-max') ?? FALLBACK_UPLOAD_LIMITS.chunkedMax,
    singleMax: metaNumber('ipp-upload-single-max') ?? FALLBACK_UPLOAD_LIMITS.singleMax,
  };
}

export function isChunkedEnabled(limits: UploadLimits): boolean {
  return limits.chunkedMax > 0 && limits.chunkSize > 0;
}

export function routeUpload(size: number, limits: UploadLimits): UploadRoute {
  const fitsDirect = limits.singleMax <= 0 || size <= limits.singleMax;
  const fitsChunked = isChunkedEnabled(limits) && size <= limits.chunkedMax;
  if (fitsChunked && (!fitsDirect || size > limits.chunkSize)) return 'chunked';
  return fitsDirect ? 'single' : 'too-large';
}
