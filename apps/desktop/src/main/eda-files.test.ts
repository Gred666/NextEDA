import { mkdirSync, mkdtempSync, symlinkSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { findEdaFiles, resolveEdaFile } from "./eda-files";

let dir: string;
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "nexteda-eda-files-"));
});
afterEach(async () => {
  await rm(dir, { recursive: true, force: true });
});
const touch = (rel: string) => {
  const p = join(dir, ...rel.split("/"));
  mkdirSync(join(p, ".."), { recursive: true });
  writeFileSync(p, "x");
};

describe("项目里的嘉立创工程文件", () => {
  it("列出 .eprj3（大小写不论、排好序、相对路径用 /），跳过助手的工作副本和别的无关目录", async () => {
    touch("hardware/b/b.eprj3");
    touch("hardware/a/A.EPRJ3");
    touch("hardware/a/readme.md");
    touch(".nexteda/workcopy/r1/hardware/a/a.eprj3");
    touch("node_modules/x/y.eprj3");
    touch("top.eprj3");
    expect(await findEdaFiles(dir)).toEqual(["hardware/a/A.EPRJ3", "hardware/b/b.eprj3", "top.eprj3"]);
  });

  it("太深的不找，没有的返回空", async () => {
    touch("a/b/c/d/e/f.eprj3");
    expect(await findEdaFiles(dir)).toEqual([]);
    expect(await findEdaFiles(join(dir, "不存在"))).toEqual([]);
  });

  it("要打开的必须是列出来的：随便给的路径、上一级、绝对路径都不认", async () => {
    touch("hardware/a/a.eprj3");
    expect(await resolveEdaFile(dir, "hardware/a/a.eprj3")).toEqual({
      ok: true,
      path: join(dir, "hardware", "a", "a.eprj3"),
    });
    for (const bad of [
      "../outside.eprj3",
      "hardware/a/../a/a.eprj3",
      join(dir, "hardware/a/a.eprj3"),
      42,
      undefined,
    ]) {
      expect((await resolveEdaFile(dir, bad)).ok, String(bad)).toBe(false);
    }
  });

  it("符号链接不跟（本机没有创建链接的权限时跳过这条）", async () => {
    touch("real/r.eprj3");
    try {
      symlinkSync(join(dir, "real"), join(dir, "link"), "dir");
      symlinkSync(join(dir, "real", "r.eprj3"), join(dir, "l.eprj3"), "file");
    } catch {
      return;
    }
    expect(await findEdaFiles(dir)).toEqual(["real/r.eprj3"]);
  });
});
