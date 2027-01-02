import { md5 } from '@noble/hashes/legacy.js';
import { bytesToHex } from '@noble/hashes/utils.js';

/**
 * The MD5 of a file, which is how Nexus Mods recognizes files. Reads it in
 * pieces, so large archives don't have to fit in memory and the page stays
 * usable. `null` when `cancelled` says to stop.
 */
export async function fileMd5(file: File, progress: (percent: number) => void, cancelled: () => boolean): Promise<string | null> {
  const size = 4 * 1024 * 1024;
  const hash = md5.create();
  for (let start = 0; start < file.size; start += size) {
    hash.update(new Uint8Array(await file.slice(start, start + size).arrayBuffer()));
    if (cancelled()) return null;
    progress(Math.floor((Math.min(start + size, file.size) / file.size) * 100));
  }
  return bytesToHex(hash.digest());
}
