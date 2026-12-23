// NextEDA tool tests: the offline "upstream + patches = files" check must notice drift, and the manifest must list every file.
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { verifyChain, gitBlobId, parsePatch } from './verify-upstream.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

function copyOfPlugin() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'review-schematic-copy-'));
  fs.cpSync(ROOT, dir, { recursive: true });
  return dir;
}

test('the committed files are upstream plus the patches (offline chain check)', () => {
  assert.deepEqual(verifyChain(ROOT), []);
});

test('editing a patched file without regenerating the patches is reported', () => {
  const dir = copyOfPlugin();
  try {
    fs.appendFileSync(path.join(dir, 'scripts', 'lint.mjs'), '\n// drift\n');
    assert.match(verifyChain(dir).join('\n'), /scripts\/lint\.mjs: on disk/);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('editing an untouched upstream file is reported', () => {
  const dir = copyOfPlugin();
  try {
    fs.appendFileSync(path.join(dir, 'scripts', 'parse-netlist.mjs'), '\n// drift\n');
    assert.match(verifyChain(dir).join('\n'), /scripts\/parse-netlist\.mjs: on disk/);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('a file that no patch explains is reported, and so is a missing patch', () => {
  const dir = copyOfPlugin();
  try {
    fs.writeFileSync(path.join(dir, 'scripts', 'extra.mjs'), 'export {};\n');
    assert.match(verifyChain(dir).join('\n'), /extra\.mjs: not explained/);
    fs.rmSync(path.join(dir, 'scripts', 'extra.mjs'));
    fs.rmSync(path.join(dir, 'patches', '0001-remove-bridge-cli-live-collectors.patch'));
    assert.match(verifyChain(dir).join('\n'), /does not follow the previous step/);
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});

test('gitBlobId matches git hash-object and parsePatch demands full-length ids', () => {
  assert.equal(gitBlobId(Buffer.from('hello\n')), 'ce013625030ba8dba906f756967f9e9ca394464a');
  assert.throws(() => parsePatch('diff --git a/x b/x\nindex abc..def 100644\n--- a/x\n+++ b/x\n', 'short.patch'), /full-length index/);
});

test('nexteda-plugin.json lists every file of the plugin and nothing else', () => {
  const manifest = JSON.parse(fs.readFileSync(path.join(ROOT, 'nexteda-plugin.json'), 'utf8'));
  const onDisk = [];
  const walk = dir => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else onDisk.push(path.relative(ROOT, full).split(path.sep).join('/'));
    }
  };
  walk(ROOT);
  assert.deepEqual([...manifest.files].sort(), onDisk.filter(f => f !== 'nexteda-plugin.json').sort());
});

// Apache-2.0 section 4(b): a modified upstream file carries a prominent notice that NextEDA changed it, as
// NOTICE says. Files the patches add are NextEDA's own and need none.
test('every upstream file a patch changes says at the top that NextEDA modified it', () => {
  const changed = new Set();
  const added = new Set();
  for (const name of fs.readdirSync(path.join(ROOT, 'patches')).sort()) {
    const text = fs.readFileSync(path.join(ROOT, 'patches', name), 'utf8');
    for (const [, file, header] of text.matchAll(/^diff --git a\/(\S+) b\/\S+\n((?:(?!diff --git|@@).*\n)*)/gm)) {
      (/^new file mode/m.test(header) ? added : changed).add(file);
    }
  }
  const missing = [];
  for (const file of [...changed].filter(f => !added.has(f) && fs.existsSync(path.join(ROOT, f)))) {
    const head = fs.readFileSync(path.join(ROOT, file), 'utf8').split('\n').slice(0, 3).join('\n');
    if (!/Modified by NextEDA from easyeda-schematic-review-skill@|"nexteda\.modified"/.test(head)) missing.push(file);
  }
  assert.ok(changed.size >= 8, 'the patches change upstream files');
  assert.deepEqual(missing, []);
});
