// Test export_3d.js against a fake editor: valid OBJ export, unsupported format, empty PCB, BETA errors.
const { test } = require("node:test");
const assert = require("node:assert/strict");
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const AsyncFunction = Object.getPrototypeOf(async function () {}).constructor;
const src = readFileSync(join(__dirname, "../templates/v1/common.js"), "utf8") + "\n" +
  readFileSync(join(__dirname, "../templates/v1/export_3d.js"), "utf8");

class FileReader {
  async readAsDataURL(file) {
    this.result = "data:;base64," + Buffer.from(await file.arrayBuffer()).toString("base64");
    this.onload();
  }
}

const run = (eda, args = {}) =>
  new AsyncFunction("eda", "FileReader", "__NEXTEDA_ARGS__", src)(eda, FileReader, {
    target: { projectId: "p", page: "sheet", pcb: "board" }, changes: [], ...args,
  });

const base = (over = {}) => ({
  dmt_Project: { getCurrentProjectInfo: async () => ({ uuid: "p" }) },
  dmt_EditorControl: { openDocument: async () => "tab", waitForDocumentReady: async () => true },
  pcb_PrimitiveComponent: { getAll: async () => [{}] },
  pcb_PrimitiveLine: { getAll: async () => [] },
  pcb_ManufactureData: { get3DFile: async () => new Blob(["v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"]) },
  ...over,
});

test("export_3d.js exports OBJ via BETA get3DFile and rejects invalid/empty/failing cases", async () => {
  let called;
  const ok = await run(base({
    pcb_ManufactureData: {
      get3DFile: async (...a) => ((called = a), new Blob(["v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"])),
    },
  }), { format: "obj" });
  assert.equal(ok.format, "obj");
  assert.deepEqual([called[0], called[1], called[3], called[4]], ["board", "obj", "Outfit", true]);
  assert.ok(Buffer.from(ok.base64, "base64").toString("utf8").includes("f 1 2 3"));
  assert.equal(typeof ok.durationMs, "number");
  await assert.rejects(run(base(), { format: "step" }), /unsupported 3D export format "step"/);
  await assert.rejects(run(base({ pcb_PrimitiveComponent: { getAll: async () => [] } })), /no board outline or components/);
  await assert.rejects(run(base({ pcb_ManufactureData: { get3DFile: async () => undefined } })), /returned no file/);
  await assert.rejects(run(base({ pcb_ManufactureData: { get3DFile: async () => { throw new Error("boom"); } } })), /failed: boom/);
});
