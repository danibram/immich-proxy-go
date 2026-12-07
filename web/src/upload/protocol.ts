export interface UploadOptions {
  checksum?: string;
  onProgress: (percent: number) => void;
  onForwarding?: () => void;
}

export interface ChunkUploadRequest {
  uploadId: string;
  start: number;
  total: number;
  chunk: Blob;
  meta?: {
    name: string;
    contentType: string;
    fileCreatedAt: string;
    fileModifiedAt: string;
    checksum?: string;
  };
  onBodySent?: () => void;
  onProgress?: (loaded: number) => void;
}

export function chunkEndExclusive(request: ChunkUploadRequest): number {
  return request.start + request.chunk.size;
}

export function completesUpload(request: ChunkUploadRequest): boolean {
  return chunkEndExclusive(request) === request.total;
}

export type UploadResult =
  | { id: string; status?: string }
  | { status: 'duplicate' };
