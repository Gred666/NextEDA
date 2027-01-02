import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const PACK_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SOURCE_URL = "https://jlcpcb.com/capabilities/pcb-capabilities";
const SNAPSHOT_DATE = "2027-01-02";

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
    assert.ok(node > 0, `${keyPath} must be > 0, got ${node}`);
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
  assert.equal(manifest.version, "0.4.0");
  assert.equal(manifest.kind, "pack");
  assert.equal(manifest.entry, undefined);
  assert.deepEqual(manifest.files, [
    "jlcpcb-4layer-stackups.json",
    "jlcpcb-6layer-stackups.json",
    "jlcpcb-dfm-limits.json",
    "skills/multilayer-impedance.md",
  ]);
  assert.equal(manifest.permissions.filesystem, "none");
  assert.equal(manifest.permissions.network, "none");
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
  assert.equal(doc.reviewBy, "2027-04-02");
  assert.equal(doc.sourceUrl, SOURCE_URL);
  assert.ok(typeof doc.notes === "string" && doc.notes.length > 0);

  const entries = Object.entries(doc.rules);
  assert.equal(entries.length, 11, "must define DFM-001 through DFM-011");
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

  const hdi = r.blindBuriedVias;
  assert.ok(hdi.minLayers < hdi.noHaslMinLayers && hdi.noHaslMinLayers < hdi.maxLayers);
  assert.ok(hdi.blind.minMm < hdi.blind.standardMaxMm && hdi.blind.standardMaxMm < hdi.blind.extremeMaxMm);
  assert.ok(hdi.blind.toSameNetViaMinMm < hdi.blind.toDiffNetViaMinMm && hdi.blind.toDiffNetViaMinMm < hdi.blind.toRoutedEdgeMinMm);
  assert.ok(hdi.buried.extremeMinMm < hdi.buried.standardMinMm && hdi.buried.standardMinMm < hdi.buried.maxMm);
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

test("jlcpcb-6layer-stackups.json metadata, physical stack sums, symmetry, and monotonicity", () => {
  const raw = fs.readFileSync(path.join(PACK_DIR, "jlcpcb-6layer-stackups.json"));
  assertCleanLf(raw, "jlcpcb-6layer-stackups.json");
  const doc = JSON.parse(raw.toString("utf8"));

  assert.equal(doc.schemaVersion, 1);
  assert.equal(doc.snapshotDate, "2027-01-02");
  assert.equal(doc.reviewBy, "2027-04-02");
  assert.ok(doc.source.includes("jlcpcb.com/pcb-impedance-calculator"));
  assert.ok(doc.source.includes("jlcpcb.com/impedance"));
  assertPositiveFiniteNumbers(doc, "jlcpcb-6layer-stackups");

  const expectedIds = [
    "JLC06161H-1080",
    "JLC06161H-2116A",
    "JLC06161H-3313",
    "JLC06161H-7628",
  ];
  assert.deepEqual(Object.keys(doc.stackups).sort(), expectedIds);

  for (const id of expectedIds) {
    const st = doc.stackups[id];
    assert.equal(st.id, id);
    assert.equal(st.layerCount, 6);
    assert.equal(st.layerRoles.length, 6);
    assert.ok(Array.isArray(st.layerStack) && st.layerStack.length >= 11, `${id} layerStack`);
    assert.equal(st.layerStack.filter(l => l.kind === "copper").length, 6, `${id} must have 6 copper layers`);

    // Outer layers and outer prepregs must be symmetric
    assert.equal(st.layerStack[0].thicknessMm, st.layerStack.at(-1).thicknessMm, `${id} outer copper symmetry`);
    assert.equal(st.layerStack[1].thicknessMm, st.layerStack.at(-2).thicknessMm, `${id} outer prepreg symmetry`);
    assert.equal(st.layerStack[1].thicknessMm, st.pressedDielectricMm, `${id} L1-L2 matches pressedDielectricMm`);

    // Total layer stack sum must match JLCPCB finishedThicknessMm within 0.01 mm and 1.6 mm +/- 10%
    const sumMm = st.layerStack.reduce((acc, l) => acc + l.thicknessMm, 0);
    assert.ok(
      Math.abs(sumMm - st.finishedThicknessMm) <= 0.01,
      `${id} stack sum ${sumMm.toFixed(4)} mm diverges from finishedThicknessMm ${st.finishedThicknessMm} mm`,
    );
    assert.ok(sumMm >= 1.44 && sumMm <= 1.76, `${id} stack sum ${sumMm} outside 1.6 mm +/- 10%`);

    // Reference points: microstrip 50 Ohm & diff_microstrip 90 Ohm present with consistent mm/mil conversion
    const se50 = st.referencePoints.find(p => p.topology === "microstrip" && p.targetOhm === 50);
    const diff90 = st.referencePoints.find(p => p.topology === "diff_microstrip" && p.targetOhm === 90);
    assert.ok(se50 && diff90, `${id} missing outer microstrip reference points`);
    for (const rp of st.referencePoints) {
      assert.ok(Math.abs(rp.widthMil * 0.0254 - rp.widthMm) <= 0.0005, `${id} ${rp.topology} width mm/mil mismatch`);
      if (rp.spacingMil !== undefined) {
        assert.ok(Math.abs(rp.spacingMil * 0.0254 - rp.spacingMm) <= 0.0005, `${id} ${rp.topology} spacing mismatch`);
      }
      assert.ok(rp.source.includes("2027-01-02"), `${id} ${rp.topology} missing read date`);
    }
  }

  // Physical monotonicity: thicker L1-L2 dielectric requires wider 50 Ohm SE and 90 Ohm diff trace widths
  const ordered = ["JLC06161H-1080", "JLC06161H-3313", "JLC06161H-2116A", "JLC06161H-7628"].map(k => doc.stackups[k]);
  for (let i = 1; i < ordered.length; i++) {
    assert.ok(ordered[i - 1].pressedDielectricMm < ordered[i].pressedDielectricMm);
    const w50Prev = ordered[i - 1].referencePoints.find(p => p.topology === "microstrip" && p.targetOhm === 50).widthMm;
    const w50Cur = ordered[i].referencePoints.find(p => p.topology === "microstrip" && p.targetOhm === 50).widthMm;
    assert.ok(w50Prev < w50Cur, "50 Ohm trace width must increase with dielectric height");
    const w90Prev = ordered[i - 1].referencePoints.find(p => p.topology === "diff_microstrip" && p.targetOhm === 90).widthMm;
    const w90Cur = ordered[i].referencePoints.find(p => p.topology === "diff_microstrip" && p.targetOhm === 90).widthMm;
    assert.ok(w90Prev < w90Cur, "90 Ohm diff trace width must increase with dielectric height");
  }

  // JLC06161H-3313 includes inner L3 stripline reference points (50 Ohm SE and 90 Ohm diff)
  const s3313 = doc.stackups["JLC06161H-3313"];
  assert.ok(s3313.referencePoints.some(p => p.topology === "stripline" && p.signalLayer === "L3" && p.targetOhm === 50));
  assert.ok(s3313.referencePoints.some(p => p.topology === "diff_stripline" && p.signalLayer === "L3" && p.targetOhm === 90));
});
