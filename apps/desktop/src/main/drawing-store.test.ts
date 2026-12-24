import { mkdtempSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { DrawingStore } from "./drawing-store";

const svg = { mime: "image/svg+xml", data: Buffer.from("<svg/>").toString("base64") };

describe("DrawingStore", () => {
  it("按项目各存一张，换格式时旧的去掉", async () => {
    const root = mkdtempSync(join(tmpdir(), "nexteda-draw-"));
    const store = new DrawingStore(root);
    expect(await store.keep(join(root, "a"), svg)).toBe(true);
    expect(await store.read(join(root, "a"))).toBe(`data:image/svg+xml;base64,${svg.data}`);
    expect(await store.read(join(root, "b"))).toBeUndefined();
    await store.keep(join(root, "a"), { mime: "image/png", data: "AAAA" });
    expect(readdirSync(join(root, "drawings"))).toHaveLength(1);
    await store.forget(join(root, "a"));
    expect(await store.read(join(root, "a"))).toBeUndefined();
  });

  it("别的类型、不是 base64 的、太大的不收", async () => {
    const root = mkdtempSync(join(tmpdir(), "nexteda-draw-"));
    const store = new DrawingStore(root);
    for (const bad of [
      null,
      { mime: "text/html", data: svg.data },
      { mime: "constructor", data: svg.data },
      { mime: "image/png", data: "../../x" },
      { mime: "image/png", data: "A".repeat(3 * 1024 * 1024) },
    ])
      expect(await store.keep(root, bad)).toBe(false);
  });
});
