import { describe, expect, it } from "vitest";
import { coreArg, probeVersion } from "./core";

// 用当前 Node 冒充核心，覆盖真实子进程的各种结局
const node = process.execPath;
const run = (script: string, limits = { timeoutMs: 5_000, maxBytes: 4_096 }) =>
  probeVersion({ command: node, args: ["-e", script] }, limits);

describe("coreArg", () => {
  it("取 --core= 后面的路径", () => {
    expect(coreArg(["electron", ".", "--core=D:/x/nexteda-core.exe"])).toBe("D:/x/nexteda-core.exe");
  });
  it("没给或给空都当没指定", () => {
    expect(coreArg(["electron", "."])).toBeUndefined();
    expect(coreArg(["--core="])).toBeUndefined();
  });
});

describe("probeVersion", () => {
  it("认得「名字 版本号」一行", async () => {
    expect(await run("console.log('nexteda-core 0.1.0')")).toEqual({
      ok: true,
      version: "nexteda-core 0.1.0",
    });
  });
  it("退出码不是 0 时带上标准错误", async () => {
    const r = await run("console.error('boom'); process.exit(3)");
    expect(r).toEqual({ ok: false, reason: "退出码 3：boom" });
  });
  it("看不懂的输出不当成功", async () => {
    expect(await run("console.log('hello')")).toEqual({ ok: false, reason: "看不懂的版本输出：hello" });
  });
  it("超时就杀掉并报超时", async () => {
    const r = await run("setTimeout(() => {}, 10000)", { timeoutMs: 300, maxBytes: 4_096 });
    expect(r).toEqual({ ok: false, reason: "超时（300 ms）" });
  });
  it("输出超上限就停", async () => {
    const r = await run("process.stdout.write('x'.repeat(10000))", { timeoutMs: 5_000, maxBytes: 4_096 });
    expect(r).toEqual({ ok: false, reason: "输出超过 4096 字节" });
  });
  it("找不到可执行文件报启动失败", async () => {
    const r = await probeVersion({ command: "D:/no/such/nexteda-core.exe", args: ["--version"] });
    expect(r.ok).toBe(false);
    expect(!r.ok && r.reason.startsWith("启动失败")).toBe(true);
  });
});
