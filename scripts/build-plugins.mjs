#!/usr/bin/env node
/**
 * Puts our plugins together as they are shipped, in `target/plugins`: the files each manifest under
 * `plugins/` lists, and for a plugin written in Rust the WebAssembly built from it, with the licences
 * of the crates inside. The host in development, the test cases, the installer and the packages for
 * the market all take them from there.
 *
 *   node scripts/build-plugins.mjs
 *
 * Only what changed is written, so several runs at once do not disturb each other.
 */

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { cargoMetadata, cratesFromMetadata, renderPackages } from "../apps/desktop/scripts/third-party.mjs";
import { computePluginContentSha256, resolveSafePluginFile } from "./plugin-files.mjs";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const MANIFEST = "nexteda-plugin.json";
const NOTICES = "THIRD-PARTY-NOTICES.txt";
const TARGET = "wasm32-wasip1";

export function builtPluginsDir(repoRoot = REPO_ROOT) {
  return path.join(targetDir(repoRoot), "plugins");
}

function targetDir(repoRoot) {
  return path.resolve(repoRoot, process.env.CARGO_TARGET_DIR || "target");
}

/** Builds everything and returns the folder. */
export function buildPlugins({ repoRoot = REPO_ROOT } = {}) {
  const sources = path.join(repoRoot, "plugins");
  const plugins = fs
    .readdirSync(sources)
    .filter((name) => fs.existsSync(path.join(sources, name, MANIFEST)))
    .map((name) => {
      const dir = path.join(sources, name);
      const manifest = JSON.parse(fs.readFileSync(path.join(dir, MANIFEST), "utf8"));
      const crate =
        manifest.kind === "wasm" && fs.existsSync(path.join(dir, "Cargo.toml"))
          ? path.basename(manifest.entry, ".wasm")
          : null;
      return { name, dir, manifest, crate };
    });
  const crates = plugins.filter((p) => p.crate).map((p) => p.crate);
  if (crates.length > 0) compile(repoRoot, crates);
  const metadata = crates.length > 0 ? cargoMetadata(repoRoot, TARGET) : null;

  const out = builtPluginsDir(repoRoot);
  for (const { name, dir, manifest, crate } of plugins) {
    const files = new Map();
    for (const rel of manifest.files) {
      if (crate && rel === manifest.entry) {
        files.set(rel, fs.readFileSync(path.join(targetDir(repoRoot), TARGET, "release", rel)));
      } else if (crate && rel === NOTICES) {
        const inside = cratesFromMetadata(metadata, [crate]);
        files.set(rel, Buffer.from(`${renderPackages(`Rust crates inside ${manifest.entry}`, inside).join("\n")}\n`));
      } else {
        files.set(rel, fs.readFileSync(resolveSafePluginFile(dir, rel)));
      }
    }
    const to = path.join(out, name);
    for (const [rel, bytes] of files) writeIfChanged(path.join(to, ...rel.split("/")), bytes);
    // Compiling gives other bytes on another computer, so the hash cannot be in the source.
    const text = crate
      ? `${JSON.stringify({ ...manifest, contentSha256: computePluginContentSha256(to, manifest.files) }, null, 2)}\n`
      : fs.readFileSync(path.join(dir, MANIFEST));
    writeIfChanged(path.join(to, MANIFEST), Buffer.from(text));
    removeOthers(to, new Set([MANIFEST, ...manifest.files]));
  }
  for (const name of fs.readdirSync(out)) {
    if (!plugins.some((p) => p.name === name)) fs.rmSync(path.join(out, name), { recursive: true, force: true });
  }
  return out;
}

function compile(repoRoot, crates) {
  const args = ["build", "--locked", "--release", "--target", TARGET, ...crates.flatMap((c) => ["-p", c])];
  // Error messages inside the program name source files: not by where they are on this computer,
  // which would also name its user.
  const cargoHome = process.env.CARGO_HOME || path.join(os.homedir(), ".cargo");
  const flags = [
    `--remap-path-prefix=${cargoHome}=cargo`,
    `--remap-path-prefix=${repoRoot}=nexteda`,
    "-Cstrip=symbols",
    "-Ctarget-feature=+simd128",
  ];
  // The C code of SQLite, in the experience library, needs clang. Its own headers stand in for an SDK.
  const libc = path.join(repoRoot, "plugins/experience-library/libc").replaceAll("\\", "/");
  const env = {
    ...process.env,
    CARGO_ENCODED_RUSTFLAGS: flags.join("\x1f"),
    CC_SHELL_ESCAPED_FLAGS: "1",
    CFLAGS_wasm32_wasip1: `-nostdlibinc -isystem "${libc}" -DSQLITE_OS_OTHER=1 -DSQLITE_TEMP_STORE=3 -DSQLITE_OMIT_WAL`,
  };
  const run = spawnSync("cargo", args, { cwd: repoRoot, encoding: "utf8", env });
  if (run.error || run.status !== 0) {
    const why = run.error?.message ?? run.stderr;
    const clang = /failed to find tool "?clang/i.test(why)
      ? "\n\nThe experience library is built with clang: install LLVM (https://releases.llvm.org) and put it on PATH."
      : "";
    throw new Error(`cargo ${args.join(" ")} failed: ${why}${clang}`);
  }
}

function writeIfChanged(file, bytes) {
  if (fs.existsSync(file) && fs.readFileSync(file).equals(bytes)) return;
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const part = `${file}.${process.pid}.part`;
  fs.writeFileSync(part, bytes);
  fs.renameSync(part, file);
}

/** What an earlier version of the plugin listed. */
function removeOthers(dir, keep, prefix = "") {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const rel = `${prefix}${entry.name}`;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if ([...keep].some((file) => file.startsWith(`${rel}/`))) removeOthers(full, keep, `${rel}/`);
      else fs.rmSync(full, { recursive: true, force: true });
    } else if (!keep.has(rel) && !entry.name.endsWith(".part")) {
      fs.rmSync(full, { force: true });
    }
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  console.log(buildPlugins());
}
