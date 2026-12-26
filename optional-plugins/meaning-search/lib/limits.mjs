// The host's limits (docs/插件规范.md 八). Its limit for a package holds for the zip too.
export const MAX_FILE_BYTES = 16 * 1024 * 1024;
export const MAX_TOTAL_BYTES = 64 * 1024 * 1024;

/** The total size of `files` (`{ name: Buffer }`), or an error when the host would refuse them. */
export function checkLimits(files, zip) {
  const large = Object.keys(files).filter((name) => files[name].length > MAX_FILE_BYTES);
  if (large.length > 0) throw new Error(`over the host's limit of 16 MiB a file: ${large.join(', ')}`);
  const total = Object.values(files).reduce((sum, data) => sum + data.length, 0);
  if (total > MAX_TOTAL_BYTES || zip.length > MAX_TOTAL_BYTES) {
    throw new Error(`over the host's limit of 64 MiB: ${total} bytes of files, ${zip.length} of zip`);
  }
  return total;
}
