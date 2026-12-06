import { sha1 } from '@noble/hashes/sha1';
import { bytesToHex } from '@noble/hashes/utils';

export const HASH_SLICE_BYTES = 5 * 1024 * 1024;

function blobToArrayBuffer(blob: Blob): Promise<ArrayBuffer> {
  if (typeof blob.arrayBuffer === 'function') return blob.arrayBuffer();
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as ArrayBuffer);
    reader.onerror = () => reject(reader.error ?? new Error('failed to read blob'));
    reader.readAsArrayBuffer(blob);
  });
}

export async function sha1HexOfBlob(blob: Blob, sliceBytes = HASH_SLICE_BYTES): Promise<string> {
  const hasher = sha1.create();
  for (let offset = 0; offset < blob.size; offset += sliceBytes) {
    const slice = blob.slice(offset, Math.min(offset + sliceBytes, blob.size));
    hasher.update(new Uint8Array(await blobToArrayBuffer(slice)));
  }
  return bytesToHex(hasher.digest());
}
