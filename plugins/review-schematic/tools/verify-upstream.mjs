#!/usr/bin/env node
// NextEDA tool (not an upstream file): checks "upstream files + patches/*.patch = the files in this directory".
//
//   node tools/verify-upstream.mjs                        offline chain check, no network, runs in CI
//   node tools/verify-upstream.mjs --online               fetch UPSTREAM.json's commit, apply the patches, compare bytes
//   node tools/verify-upstream.mjs --online --upstream-dir <git repo>   same, fetching from a local clone
//
// Offline: the patches carry full git blob ids (`git diff --full-index`). Starting from the blob ids of the
// retained upstream files in UPSTREAM.json, every patch's pre-image must match the id left by the previous
// patch, and the last id of every file must equal the git blob id of the file on disk. It proves the patches
// are a consistent chain that ends in the current files; only --online proves the first ids are really upstream's.
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const ZERO_ID = '0'.repeat(40);
// Files written by NextEDA rather than derived from upstream; everything else must be explained by upstream + patches.
const OWNED_FILES = new Set(['NOTICE', 'PATCHES.md', 'UPSTREAM.json', 'nexteda-plugin.json']);
const OWNED_DIRS = ['mcp/', 'patches/', 'tools/'];

const posix = p => p.split(path.sep).join('/');
const isOwned = rel => OWNED_FILES.has(rel) || OWNED_DIRS.some(d => rel.startsWith(d));

export function gitBlobId(bytes) {
  return crypto.createHash('sha1').update(`blob ${bytes.length}\0`).update(bytes).digest('hex');
}

function listFiles(dir, base = dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFiles(full, base));
    else out.push(posix(path.relative(base, full)));
  }
  return out.sort();
}

/** Parse `git diff --full-index` output into [{ file, oldId, newId }] (renames and binary patches are rejected). */
export function parsePatch(text, name) {
  const entries = [];
  const blocks = text.split(/^diff --git /m).slice(1);
  for (const block of blocks) {
    const head = block.match(/^a\/(\S+) b\/(\S+)\n/);
    if (!head || head[1] !== head[2]) throw new Error(`${name}: only in-place changes are supported (${block.split('\n')[0]})`);
    const index = block.match(/^index ([0-9a-f]{40})\.\.([0-9a-f]{40})/m);
    if (!index) throw new Error(`${name}: ${head[1]} has no full-length index line; regenerate with git diff --full-index`);
    if (/^GIT binary patch/m.test(block)) throw new Error(`${name}: binary patches are not supported`);
    entries.push({ file: head[1], oldId: index[1], newId: index[2] });
  }
  if (!entries.length) throw new Error(`${name}: no file changes found`);
  return entries;
}

export function loadUpstream(root = ROOT) {
  return JSON.parse(fs.readFileSync(path.join(root, 'UPSTREAM.json'), 'utf8'));
}

export function patchFiles(root = ROOT) {
  const dir = path.join(root, 'patches');
  return fs.readdirSync(dir).filter(f => f.endsWith('.patch')).sort().map(f => path.join(dir, f));
}

/** Offline chain check. Returns a list of problems (empty when consistent). */
export function verifyChain(root = ROOT) {
  const problems = [];
  const upstream = loadUpstream(root);
  const state = new Map(Object.entries(upstream.retained)); // file -> blob id after the patches applied so far
  for (const file of patchFiles(root)) {
    const name = path.basename(file);
    let entries;
    try { entries = parsePatch(fs.readFileSync(file, 'utf8'), name); } catch (err) { problems.push(err.message); continue; }
    for (const { file: target, oldId, newId } of entries) {
      const expected = state.get(target) ?? ZERO_ID;
      if (oldId !== expected) problems.push(`${name}: ${target} pre-image ${oldId.slice(0, 10)} does not follow the previous step (${expected.slice(0, 10)})`);
      if (newId === ZERO_ID) state.delete(target);
      else state.set(target, newId);
    }
  }
  const onDisk = listFiles(root).filter(rel => !isOwned(rel));
  for (const rel of onDisk) {
    const want = state.get(rel);
    if (!want) { problems.push(`${rel}: not explained by upstream ${upstream.commit.slice(0, 10)} or any patch`); continue; }
    const have = gitBlobId(fs.readFileSync(path.join(root, rel)));
    if (have !== want) problems.push(`${rel}: on disk ${have.slice(0, 10)} but upstream + patches give ${want.slice(0, 10)}`);
  }
  for (const rel of state.keys()) if (!onDisk.includes(rel)) problems.push(`${rel}: expected from upstream + patches but missing on disk`);
  return problems;
}

function git(args, cwd) {
  const r = spawnSync('git', ['-c', 'core.autocrlf=false', ...args], { cwd, encoding: 'buffer', maxBuffer: 64 * 1024 * 1024 });
  if (r.status !== 0) throw new Error(`git ${args.join(' ')} failed: ${r.stderr.toString('utf8').trim()}`);
  return r.stdout;
}

/** Online check: fetch the upstream commit, apply the patches in order, compare every file byte for byte. */
export function verifyOnline(root = ROOT, upstreamDir = null) {
  const problems = [];
  const upstream = loadUpstream(root);
  const work = fs.mkdtempSync(path.join(os.tmpdir(), 'review-schematic-verify-'));
  try {
    git(['init', '-q'], work);
    git(['fetch', '-q', '--depth', '1', upstreamDir ?? upstream.repository, upstream.commit], work);
    for (const [rel, blobId] of Object.entries(upstream.retained)) {
      const bytes = git(['cat-file', 'blob', `${upstream.commit}:${rel}`], work);
      if (gitBlobId(bytes) !== blobId) problems.push(`${rel}: UPSTREAM.json blob id differs from upstream ${upstream.commit.slice(0, 10)}`);
      fs.mkdirSync(path.dirname(path.join(work, rel)), { recursive: true });
      fs.writeFileSync(path.join(work, rel), bytes);
    }
    for (const file of patchFiles(root)) {
      try { git(['apply', '--whitespace=nowarn', file], work); } catch (err) { problems.push(`${path.basename(file)}: ${err.message}`); }
    }
    const expected = listFiles(work).filter(rel => !rel.startsWith('.git/'));
    const actual = listFiles(root).filter(rel => !isOwned(rel));
    for (const rel of expected) {
      if (!actual.includes(rel)) { problems.push(`${rel}: produced by upstream + patches but missing on disk`); continue; }
      if (!fs.readFileSync(path.join(work, rel)).equals(fs.readFileSync(path.join(root, rel)))) problems.push(`${rel}: differs from upstream + patches`);
    }
    for (const rel of actual) if (!expected.includes(rel)) problems.push(`${rel}: on disk but not produced by upstream + patches`);
  } finally {
    fs.rmSync(work, { recursive: true, force: true });
  }
  return problems;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const online = args.includes('--online');
  const dirIdx = args.indexOf('--upstream-dir');
  const problems = online ? verifyOnline(ROOT, dirIdx >= 0 ? args[dirIdx + 1] : null) : verifyChain(ROOT);
  const upstream = loadUpstream(ROOT);
  if (problems.length) {
    for (const p of problems) console.error(`FAIL ${p}`);
    process.exit(1);
  }
  console.log(`OK ${online ? 'online' : 'offline'}: upstream ${upstream.commit.slice(0, 10)} + ${patchFiles(ROOT).length} patches = files on disk`);
}
