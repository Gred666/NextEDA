import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const PACK_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SOURCE_URL = "https://jlcpcb.com/capabilities/pcb-capabilities";
const SNAPSHOT_DATE = "2026-12-25";

function assertCleanLf(buf, label) {
  const hasBom = buf.length >= 3 && buf[0] === 0xef && buf[1] === 0xbb && buf[2] === 0xbf;
  assert.ok(!hasBom, `${label} must not have UTF-8 BOM`);
  assert.ok(!buf.includes(0x0d), `${label} must use LF line endings`);
}

function computeContentSha256(packDir, files) {
  const sorted = [...new Set(files)].sort();
  const hasher = crypto.createHash("sha256");
  for (const rel of sorted) {
    assert.ok(!rel.startsWith("/") && !rel.includes(".."), `unsafe path: ${rel}`);
    const full = path.join(packDir, rel);
    const stat = fs.lstatSync(full);
    assert.ok(!stat.isSymbolicLink() && stat.isFile(), `not a regular file: ${rel}`);
    const fileDigest = crypto.createHash("sha256").update(fs.readFileSync(full)).digest("hex");
    hasher.update(Buffer.from(rel, "utf8"));
    hasher.update(Buffer.from([0]));
    hasher.update(Buffer.from(fileDigest, "utf8"));
    hasher.update(Buffer.from("\n", "utf8"));
  }
  return hasher.digest("hex");
}

function assertPositiveFiniteNumbers(node, keyPath) {
  if (typeof node === "number") {
    assert.ok(Number.isFinite(node), `${keyPath} must be finite`);
    if (keyPath === "silkscreenOnPad.overlapExposedPadMaxMm") {
      assert.equal(node, 0, `${keyPath} must equal 0`);
    } else {
      assert.ok(node > 0, `${keyPath} must be > 0, got ${node}`);
    }
    return;
  }
  if (Array.isArray(node)) {
    node.forEach((v, i) => assertPositiveFiniteNumbers(v, `${keyPath}[${i}]`));
    return;
  }
  if (node && typeof node === "object") {
    for (const [k, v] of Object.entries(node)) {
      assertPositiveFiniteNumbers(v, `${keyPath}.${k}`);
    }
  }
}

test("manifest matches Layer 1 pack contract and exact contentSha256", () => {
  const raw = fs.readFileSync(path.join(PACK_DIR, "nexteda-plugin.json"));
  assertCleanLf(raw, "nexteda-plugin.json");
  const manifest = JSON.parse(raw.toString("utf8"));
  assert.equal(manifest.schemaVersion, 1);
  assert.equal(manifest.id, "nexteda.pack-stackup-jlcpcb");
  assert.equal(manifest.version, "0.2.0");
  assert.equal(manifest.kind, "pack");
  assert.equal(manifest.entry, undefined);
  assert.deepEqual(manifest.files, [
    "jlcpcb-4layer-stackups.json",
    "jlcpcb-dfm-limits.json",
    "skills/multilayer-impedance.md",
  ]);
  assert.equal(manifest.permissions.filesystem, "none");
  assert.equal(manifest.permissions.network, "none");
  assert.deepEqual(manifest.permissions.credentials, []);
  assert.deepEqual(manifest.permissions.externalBinary, []);
  assert.match(manifest.contentSha256, /^[0-9a-f]{64}$/);
  assert.equal(computeContentSha256(PACK_DIR, manifest.files), manifest.contentSha256);
});

test("jlcpcb-dfm-limits.json metadata, provenance, and numeric validity", () => {
  const manifest = JSON.parse(fs.readFileSync(path.join(PACK_DIR, "nexteda-plugin.json"), "utf8"));
  const raw = fs.readFileSync(path.join(PACK_DIR, "jlcpcb-dfm-limits.json"));
  assertCleanLf(raw, "jlcpcb-dfm-limits.json");
  const doc = JSON.parse(raw.toString("utf8"));

  assert.equal(doc.schemaVersion, 1);
  assert.equal(doc.packId, manifest.id);
  assert.equal(doc.packVersion, manifest.version);
  assert.equal(doc.snapshotDate, SNAPSHOT_DATE);
  assert.equal(doc.reviewBy, "2027-03-25");
  assert.equal(doc.sourceUrl, SOURCE_URL);
  assert.ok(typeof doc.notes === "string" && doc.notes.length > 0);

  const entries = Object.entries(doc.rules);
  assert.equal(entries.length, 10, "must define DFM-001 through DFM-010");
  entries.forEach(([name, rule], idx) => {
    const expectedId = `DFM-${String(idx + 1).padStart(3, "0")}`;
    assert.equal(rule.ruleId, expectedId, `${name} ruleId mismatch`);
    assert.equal(rule.sourceUrl, SOURCE_URL, `${name} sourceUrl mismatch`);
    assert.equal(rule.readDate, SNAPSHOT_DATE, `${name} readDate mismatch`);
    assert.ok(typeof rule.section === "string" && rule.section.trim().length > 0, `${name} missing section`);
    assert.ok(typeof rule.conditions === "string" && rule.conditions.trim().length > 0, `${name} missing conditions`);
    assertPositiveFiniteNumbers(rule, name);
  });
});

test("jlcpcb-dfm-limits.json obeys physical monotonicity across all rule families", () => {
  const { rules: r } = JSON.parse(fs.readFileSync(path.join(PACK_DIR, "jlcpcb-dfm-limits.json"), "utf8"));

  for (const key of ["traceWidth", "traceSpacing"]) {
    const t = r[key];
    const outer12 = [t.outer["4+"]["1"], t.outer["1-2"]["1"], t.outer["1-2"]["2"], t.outer["1-2"]["2.5"], t.outer["1-2"]["3.5"], t.outer["1-2"]["4.5"]];
    assert.ok(outer12[0] <= outer12[1] && outer12.slice(1).every((v, i, a) => i === 0 || a[i - 1] < v));
    assert.ok(t.outer["4+"]["1"] < t.outer["4+"]["2"]);
    assert.ok(t.inner["4+"]["0.5"] <= t.inner["4+"]["1"] && t.inner["4+"]["1"] < t.inner["4+"]["2"]);
  }

  const d = r.drillSize;
  assert.ok(d.platedHole["2+"].microviaMinMm < d.platedHole["2+"].minMm && d.platedHole["2+"].minMm < d.platedHole["1"].minMm && d.platedHole["1"].minMm < d.nonPlatedHole.minMm);
  assert.ok(d.platedSlotWidth["4+"] < d.platedSlotWidth["2"] && d.platedSlotWidth["2"] < d.nonPlatedSlotWidth.minMm);

  const a = r.annularRing;
  assert.ok(a.viaRadialMinMm < a.viaRadialPreferredMm && a.viaRadialMinMm < a.pthRadialMinMm["4+"]["1"]);
  assert.ok(a.pthRadialMinMm["4+"]["1"] < a.pthRadialMinMm["2"]["1"] && a.pthRadialMinMm["2"]["1"] < a.pthRadialMinMm["2"]["2+"]);

  assert.ok(r.holeToCopper.outer.viaMm < r.holeToCopper.outer.pthMm && r.holeToCopper.outer.pthMm < r.holeToCopper.outer.pthRecommendedMm);
  assert.ok(r.holeToCopper.inner.viaMm < r.holeToCopper.inner.pthMm);
  assert.ok(r.holeToHole.viaToViaMm < r.holeToHole.padHoleToHoleMm);
  assert.ok(r.outlineClearance.routedMm < r.outlineClearance.vcutMm);
  assert.ok(r.silkscreenWidth.minLineWidthMm < r.silkscreenWidth.minTextHeightMm);
  assert.ok(r.solderMaskBridge.copper1oz.standardColorsMm < r.solderMaskBridge.copper1oz.blackWhiteMm && r.solderMaskBridge.copper1oz.blackWhiteMm < r.solderMaskBridge.copper2ozPlusMm);
});

test("jlcpcb-4layer-stackups.json parses cleanly and preserves all 3 stackups", () => {
  const stackups = JSON.parse(fs.readFileSync(path.join(PACK_DIR, "jlcpcb-4layer-stackups.json"), "utf8"));
  assert.equal(stackups.schemaVersion, 1);
  assert.deepEqual(Object.keys(stackups.stackups).sort(), [
    "JLC04161H-2116",
    "JLC04161H-3313",
    "JLC04161H-7628",
  ]);
});

test("negative: tampering 1 byte in jlcpcb-dfm-limits.json fails contentSha256", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-stackup-pack-"));
  try {
    fs.cpSync(PACK_DIR, tmpDir, { recursive: true });
    const manifest = JSON.parse(fs.readFileSync(path.join(tmpDir, "nexteda-plugin.json"), "utf8"));
    fs.appendFileSync(path.join(tmpDir, "jlcpcb-dfm-limits.json"), " ");
    assert.notEqual(computeContentSha256(tmpDir, manifest.files), manifest.contentSha256);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
