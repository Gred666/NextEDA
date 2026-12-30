import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { computeContentSha256, sourceSha256 } from "../build.mjs";
import { readScene, viewDistance } from "../src/scene.mjs";
import { sanitizeMtl, validateObj } from "../src/validate.mjs";

const DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

test("manifest conforms to Layer 1 pack + views spec, offline CSP rules, and exact contentSha256", () => {
  const raw = fs.readFileSync(path.join(DIR, "nexteda-plugin.json"));
  assert.ok(!raw.includes(0x0d), "LF endings required");
  const m = JSON.parse(raw.toString("utf8"));
  assert.equal(m.schemaVersion, 1);
  assert.equal(m.id, "nexteda.view-3d");
  assert.equal(m.kind, "pack");
  assert.equal(m.entry, undefined);
  assert.deepEqual(m.files, ["NOTICE", "board.html"]);
  assert.deepEqual(m.views, [{ id: "board3d", title: "3D", file: "board.html" }]);
  assert.deepEqual(m.permissions, { filesystem: "none", output: "none", network: "none", credentials: [], externalBinary: [] });
  assert.equal(computeContentSha256(DIR, m.files), m.contentSha256);

  const html = fs.readFileSync(path.join(DIR, "board.html"), "utf8");
  assert.ok(Buffer.byteLength(html) <= (8 << 20), "board.html <= 8 MiB");
  assert.ok(!html.includes("\r"), "board.html LF endings");
  assert.ok(html.includes(sourceSha256(DIR)), "board.html was built from this src/");
  assert.doesNotMatch(html, /<(?:script|link|img|iframe)\b[^>]*\b(?:src|href)\s*=\s*["']https?:/i);
  assert.doesNotMatch(html, /\blocalStorage\b|\bsessionStorage\b|\bindexedDB\b/);
  assert.ok(fs.readFileSync(path.join(DIR, "NOTICE"), "utf8").includes("The MIT License"));
});

test("1-byte tamper in board.html fails contentSha256 verification", () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "nexteda-3d-tamper-"));
  try {
    fs.cpSync(DIR, tmp, { recursive: true });
    const m = JSON.parse(fs.readFileSync(path.join(tmp, "nexteda-plugin.json"), "utf8"));
    fs.appendFileSync(path.join(tmp, "board.html"), " ");
    assert.notEqual(computeContentSha256(tmp, m.files), m.contentSha256);
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("sanitizeMtl strips external texture URLs and validateObj rejects corrupt inputs", () => {
  assert.equal(sanitizeMtl(""), null);
  const cleaned = sanitizeMtl("newmtl mask\nKd 0.1 0.5 0.2\nmap_Kd http://evil.example/a.png\nbump tex.jpg\nnorm n.png\n");
  assert.match(cleaned, /newmtl mask/);
  assert.doesNotMatch(cleaned, /map_Kd|bump|evil\.example|tex\.jpg|n\.png/);
  assert.match(sanitizeMtl("newmtl m\nmap_Kd data:image/png;base64,AA==\n"), /data:image\/png/);
  assert.throws(() => sanitizeMtl("Kd 1 1 1\n"), /newmtl/);
  assert.throws(() => sanitizeMtl("newmtl m\0bad"), /非法二进制/);
  validateObj("v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n");
  assert.throws(() => validateObj(""), /为空/);
  assert.throws(() => validateObj("v 0 0 0\n"), /顶点或三角面/);
  assert.throws(() => validateObj("v 0 0 0\0\nf 1 2 3"), /非法二进制/);
});

test("a failed export says why, and is not taken for one that never ran", () => {
  assert.deepEqual(readScene({ status: "error", errorMessage: "编辑器没开" }), { kind: "error", text: "编辑器没开" });
  assert.equal(readScene({ status: "error" }).kind, "error");
  const failed = { isError: true, content: [{ type: "text", text: "BETA API missing" }, { type: "image" }] };
  assert.deepEqual(readScene(failed), { kind: "error", text: "BETA API missing" });
  assert.equal(readScene({ isError: true }).kind, "error");
  assert.equal(readScene({ status: "empty" }).kind, "empty");
});

test("a result that carries no model leaves the page alone; a model is read bare or as structuredContent", () => {
  // As `jlceda_export_3d` answers: names of files.
  const exported = { structuredContent: { format: "obj", objFile: "board.obj", mtlFile: "board.mtl", faceCount: 12 } };
  for (const other of [exported, {}, null, undefined, "x", { structuredContent: null }]) assert.equal(readScene(other), null);
  const scene = { objText: "v 0 0 0", mtlText: "newmtl a" };
  assert.deepEqual(readScene(scene), { kind: "model", ...scene });
  assert.deepEqual(readScene({ structuredContent: scene }), { kind: "model", ...scene });
  // Empty text is a broken file, which the loader reports, not a missing one.
  assert.equal(readScene({ objText: "" }).kind, "model");
});

test("a narrow pane stands further back, so that the sides of the board stay in view", () => {
  const wide = viewDistance(50, 38, 1.6);
  assert.equal(wide, viewDistance(50, 38, 1));
  const narrow = viewDistance(50, 38, 0.5);
  assert.ok(narrow > wide * 1.8, `${narrow} ${wide}`);
});
