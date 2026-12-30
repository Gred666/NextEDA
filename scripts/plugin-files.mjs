/** The files a plugin's manifest lists, and the hash the host takes of them. Node built-ins only. */

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const HASH_CHUNK_BYTES = 256 * 1024;

/** Stream-hash a file with a fixed 256 KiB buffer (avoids 100 MiB RAM spikes on node.exe). */
export function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  const buf = Buffer.allocUnsafe(HASH_CHUNK_BYTES);
  const fd = fs.openSync(filePath, "r");
  try {
    while (true) {
      const bytesRead = fs.readSync(fd, buf, 0, buf.length, null);
      if (bytesRead === 0) break;
      hash.update(bytesRead === buf.length ? buf : buf.subarray(0, bytesRead));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

/** Match crates/host/src/plugins.rs `compute_plugin_content_sha256` byte-for-byte. */
export function computePluginContentSha256(pluginDir, files) {
  const sorted = [...new Set(files)].sort();
  const hash = crypto.createHash("sha256");
  for (const rel of sorted) {
    const safePath = resolveSafePluginFile(pluginDir, rel);
    const digest = sha256File(safePath);
    hash.update(`${rel}\0${digest}\n`);
  }
  return hash.digest("hex");
}

export function resolveSafePluginFile(rootDir, relPath) {
  if (typeof relPath !== "string" || !relPath.length) {
    throw new Error("empty relative path in plugin manifest");
  }
  if (relPath.includes("\0") || relPath.includes("\\")) {
    throw new Error(`unsafe relative path in manifest: ${relPath}`);
  }
  if (relPath.startsWith("/") || /^[A-Za-z]:/.test(relPath)) {
    throw new Error(`absolute path rejected in manifest: ${relPath}`);
  }
  const parts = relPath.split("/");
  for (const p of parts) {
    if (!p || p === "." || p === "..") {
      throw new Error(`path traversal or empty segment rejected in manifest: ${relPath}`);
    }
  }
  // Check every path component for symlinks/reparse points.
  let cur = rootDir;
  for (let i = 0; i < parts.length; i++) {
    cur = path.join(cur, parts[i]);
    const st = fs.lstatSync(cur);
    if (st.isSymbolicLink()) {
      throw new Error(`symbolic link rejected in plugin tree: ${relPath}`);
    }
    if (i < parts.length - 1 && !st.isDirectory()) {
      throw new Error(`expected directory along path: ${relPath}`);
    }
    if (i === parts.length - 1 && !st.isFile()) {
      throw new Error(`expected regular file in manifest: ${relPath}`);
    }
  }
  return cur;
}
