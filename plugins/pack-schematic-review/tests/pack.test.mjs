// pack-schematic-review (#365): the review method and the upstream references the lead reads with pack_read.
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const PACK_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const REPO_ROOT = path.resolve(PACK_DIR, "..", "..");
const ENGINE_DIR = path.join(REPO_ROOT, "plugins", "review-schematic");
const PACK_ID = "nexteda.pack-schematic-review";
const METHOD = "skills/schematic-review-method.md";

/**
 * Upstream easyeda/easyeda-schematic-review-skill e025efc9dae1bd7018b4184426a0ee234ba2f811: git blob ids of the
 * files this pack ships unchanged. A changed byte means the file is no longer upstream's, and NOTICE would lie.
 */
const UPSTREAM_UNCHANGED = {
  LICENSE: "261eeb9e9f8b2b4b0d119366dda99c6fd7d35c64",
  "references/rule-catalog.md": "b242cc04781008a6e0524725ac30c6d14820ccc2",
  "references/ai-prompts.md": "2c3baefb97825fae093669b49ba3532dc12b8318",
  "references/report-schema.md": "51215ad3e6597194c832bd5049dee8571b64e366",
  "references/netlist-format.md": "ea5da54fef38f93843f4738b3e2ddd14e427b2cd",
  "references/drc-rules.md": "f5e53feb7423705294ed5b3d257ab5983e31f76f",
};
/** Shipped as the review engine ships it (upstream plus its patches 0007 and 0010): the packets point at this checklist. */
const SAME_AS_ENGINE = ["references/review-checklist.md"];
const OWN_FILES = ["NOTICE", METHOD];
const LOCAL_PATH_RE = /(?:(?<![A-Za-z])[A-Za-z]:[\\/]|\/Users\/|\/home\/)/;
const COLLECTOR_RE = /\b(?:bridge|run-api-gateway|lceda-pro|--source\s+(?:cli|live))\b/i;
const EXEC_CODE_FENCE_RE =
  /^[ \t]*(?:```|~~~)[ \t]*(?:sh|shell|bash|zsh|powershell|pwsh|ps1|cmd|bat|js|mjs|cjs|javascript|node|ts|typescript|py|python)\b/im;

const gitBlobId = (bytes) =>
  crypto.createHash("sha1").update(`blob ${bytes.length}\0`).update(bytes).digest("hex");
const manifest = () => JSON.parse(fs.readFileSync(path.join(PACK_DIR, "nexteda-plugin.json"), "utf8"));
const read = (rel) => fs.readFileSync(path.join(PACK_DIR, rel), "utf8");

/** The host's contentSha256 (crates/plugin-sdk): sorted files, `path\0sha256\n` each. */
function contentSha256(dir, files) {
  const hash = crypto.createHash("sha256");
  for (const rel of [...files].sort()) {
    hash
      .update(`${rel}\0`)
      .update(crypto.createHash("sha256").update(fs.readFileSync(path.join(dir, rel))).digest("hex"))
      .update("\n");
  }
  return hash.digest("hex");
}

function listFiles(dir, prefix = "") {
  return fs.readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) return listFiles(path.join(dir, entry.name), rel);
    assert.ok(entry.isFile(), `${rel} is neither a file nor a directory`);
    return [rel];
  });
}

test("the manifest is a Layer 1 pack that lists every data file and nothing else", () => {
  const m = manifest();
  assert.equal(m.id, PACK_ID);
  assert.equal(m.kind, "pack");
  assert.equal(m.license, "Apache-2.0");
  assert.deepEqual(m.permissions, {
    filesystem: "none",
    output: "none",
    network: "none",
    credentials: [],
    externalBinary: [],
  });
  assert.equal(m.entry, undefined, "a pack has no entry point");
  const onDisk = listFiles(PACK_DIR).filter((f) => f !== "nexteda-plugin.json" && !f.startsWith("tests/"));
  assert.deepEqual([...m.files].sort(), onDisk.sort());
  assert.deepEqual(
    [...m.files].sort(),
    [...Object.keys(UPSTREAM_UNCHANGED), ...SAME_AS_ENGINE, ...OWN_FILES].sort(),
    "every file is accounted for in NOTICE's three groups",
  );
  assert.equal(m.contentSha256, contentSha256(PACK_DIR, m.files));
});

test("the upstream files are byte-for-byte upstream's, and the checklist is the engine's", () => {
  for (const [rel, blob] of Object.entries(UPSTREAM_UNCHANGED)) {
    assert.equal(gitBlobId(fs.readFileSync(path.join(PACK_DIR, rel))), blob, rel);
  }
  const engineUpstream = JSON.parse(fs.readFileSync(path.join(ENGINE_DIR, "UPSTREAM.json"), "utf8"));
  assert.equal(engineUpstream.commit, "e025efc9dae1bd7018b4184426a0ee234ba2f811", "update UPSTREAM_UNCHANGED with the engine");
  assert.equal(engineUpstream.retained.LICENSE, UPSTREAM_UNCHANGED.LICENSE);
  for (const rel of SAME_AS_ENGINE) {
    assert.ok(
      fs.readFileSync(path.join(PACK_DIR, rel)).equals(fs.readFileSync(path.join(ENGINE_DIR, rel))),
      `${rel} must stay identical to the copy the review engine ships`,
    );
  }
});

test("NOTICE names the upstream commit and says what was changed", () => {
  const notice = read("NOTICE");
  assert.match(notice, /easyeda\/easyeda-schematic-review-skill/);
  assert.match(notice, /e025efc9dae1bd7018b4184426a0ee234ba2f811/);
  assert.match(notice, /Apache License, Version 2\.0/);
  for (const rel of [...Object.keys(UPSTREAM_UNCHANGED), ...SAME_AS_ENGINE, METHOD]) {
    if (rel === "LICENSE") continue;
    assert.ok(notice.includes(path.basename(rel)), `NOTICE says what ${rel} is`);
  }
  assert.match(read(METHOD), /改编自 easyeda\/easyeda-schematic-review-skill `e025efc`/, "the adapted file says so itself");
});

test("the method file is listed in the lead's pack catalog: a title and a 适用场景 line", () => {
  const text = read(METHOD);
  assert.match(text.split("\n")[0], /^# \S/);
  assert.match(text, /^\s*[-*]?\s*(?:\*\*)?适用场景(?:\*\*)?\s*[:：]\s*\S/m);
  assert.match(METHOD, /^skills\/[A-Za-z0-9][A-Za-z0-9._-]{0,95}\.md$/, "the catalog only lists skills/<name>.md");
});

test("every pack_read the method names resolves to a file of this pack", () => {
  const files = new Set(manifest().files);
  const calls = [...read(METHOD).matchAll(/pack_read\(\s*"([^"]+)"\s*,\s*"([^"]+)"\s*\)/g)];
  assert.ok(calls.length >= 3);
  for (const [, id, rel] of calls) {
    assert.equal(id, PACK_ID);
    assert.ok(files.has(rel), rel);
  }
  for (const [, rel] of read(METHOD).matchAll(/`(references\/[^`]+)`/g)) assert.ok(files.has(rel), rel);
});

test("the tools, parameters and rule ids the method names exist", () => {
  const text = read(METHOD);
  const surface = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, "tool-surface", "review-schematic.json"), "utf8"));
  const tools = new Map((surface.tools ?? surface).map((t) => [t.name, t]));
  for (const [, name] of text.matchAll(/`(schreview_[a-z_]+)`/g)) assert.ok(tools.has(name), name);
  const run = tools.get("schreview_run").inputSchema.properties;
  assert.deepEqual(run.mode.enum, ["rules", "quick", "standard", "strict"]);
  for (const mode of run.mode.enum) assert.ok(text.includes(`\`${mode}\``), `the method explains mode ${mode}`);
  const merge = tools.get("schreview_merge").inputSchema.properties;
  for (const key of ["previousRunId", "packets"]) assert.ok(merge[key] && text.includes(`\`${key}\``), key);
  for (const key of ["fileKey", "status", "findings", "openQuestions"]) {
    assert.ok(merge.packets.items.properties[key] && text.includes(`\`${key}\``), key);
  }

  const lint = fs.readFileSync(path.join(ENGINE_DIR, "scripts", "lint.mjs"), "utf8");
  for (const [rule] of text.matchAll(/\bR0\d{2}\b/g)) {
    assert.match(lint, new RegExp(`'${rule}'`), `${rule} is a rule of the engine`);
  }
  const patches = fs.readFileSync(path.join(ENGINE_DIR, "PATCHES.md"), "utf8");
  for (const rule of ["R061", "R062", "R063"]) assert.ok(patches.includes(rule), `${rule} comes from a documented patch`);
});

test("the pack holds no collector instructions, runnable code, local paths or BOMs", () => {
  for (const rel of manifest().files) {
    const bytes = fs.readFileSync(path.join(PACK_DIR, rel));
    assert.ok(!(bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf), `${rel} has a UTF-8 BOM`);
    const text = bytes.toString("utf8");
    assert.ok(!LOCAL_PATH_RE.test(text), `${rel} names a local path`);
    if (rel === "LICENSE") continue;
    assert.ok(!COLLECTOR_RE.test(text), `${rel} mentions a Bridge / CLI / live collector`);
    assert.ok(!EXEC_CODE_FENCE_RE.test(text), `${rel} has a runnable code block`);
  }
});
