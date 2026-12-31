import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { TextDecoder } from "node:util";
import { afterEach, describe, expect, it, vi } from "vitest";
import { BoundedOutputBuffer, decodeMixedLines, execProjectCommand } from "../src/exec.js";
import { PolicyEngine } from "../src/policy.js";

const tempDirs: string[] = [];
const leakedPids: number[] = [];

function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-exec-out-"));
  tempDirs.push(dir);
  return dir;
}

function isPidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return (err as NodeJS.ErrnoException)?.code === "EPERM";
  }
}

function forceKillPid(pid: number): void {
  if (!Number.isInteger(pid) || pid <= 0) return;
  try {
    process.kill(pid, "SIGKILL");
  } catch {
    // already exited
  }
}

function readPidFile(pidFile: string): number | null {
  if (!existsSync(pidFile)) return null;
  const raw = readFileSync(pidFile, "utf8").trim();
  const pid = Number(raw);
  return Number.isInteger(pid) && pid > 0 ? pid : null;
}

/**
 * The background program writes the file itself, seconds late on a busy machine. Giving up early would
 * leave it running in the test's folder, which Windows then cannot delete, and the test would pass without
 * the program it is about.
 */
async function waitForPidFile(pidFile: string): Promise<number> {
  const deadline = Date.now() + 8_000;
  while (Date.now() < deadline) {
    const pid = readPidFile(pidFile);
    if (pid !== null) return pid;
    await new Promise((r) => setTimeout(r, 30));
  }
  throw new Error("the background program never started");
}

afterEach(async () => {
  for (const pid of leakedPids.splice(0)) {
    forceKillPid(pid);
  }
  // A killed process holds its folder a little longer on Windows: retry until it lets go.
  for (const dir of tempDirs.splice(0)) {
    await rm(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
  }
});

function writeBgScript(dir: string, filename: string, sleepMs: number, message?: string): string {
  const scriptPath = path.join(dir, filename);
  writeFileSync(
    scriptPath,
    [
      'const fs = require("node:fs");',
      "fs.writeFileSync(process.argv[2], String(process.pid));",
      message ? `process.stdout.write(${JSON.stringify(message)});` : "",
      `setTimeout(() => { process.stdout.write("bg_late_done\\n"); }, ${sleepMs});`,
    ].join("\n"),
    "utf8",
  );
  return scriptPath;
}

function bgCommand(scriptPath: string, pidFile: string, parentTail: string): string {
  const nodeBin = JSON.stringify(process.execPath);
  const scriptArg = JSON.stringify(scriptPath);
  const pidArg = JSON.stringify(pidFile);
  if (process.platform === "win32") {
    return `start /b "" ${nodeBin} ${scriptArg} ${pidArg} & ${parentTail}`;
  }
  return `${nodeBin} ${scriptArg} ${pidArg} & ${parentTail}`;
}

const hiddenConsoleCodePage =
  process.platform === "win32"
    ? Number(
        /(\d+)\s*$/.exec(execFileSync("chcp.com", { windowsHide: true, encoding: "latin1" }).trim())?.[1],
      )
    : Number.NaN;

describe("execProjectCommand: background processes and timely return", { timeout: 20_000 }, () => {
  it("returns ~2s after normal exit when a background process keeps stdout open, without killing it", async () => {
    const dir = makeTempDir();
    const pidFile = path.join(dir, "bg.pid");
    const script = writeBgScript(dir, "bg-hold.cjs", 15_000, "bg_started\n");

    const started = Date.now();
    const res = await execProjectCommand(new PolicyEngine(), {
      guard: "none",
      projectRoot: dir,
      command: bgCommand(script, pidFile, "echo parent_done"),
      timeoutMs: 10_000,
    });
    const elapsed = Date.now() - started;

    const bgPid = await waitForPidFile(pidFile);
    leakedPids.push(bgPid);

    expect(res.executed).toBe(true);
    expect(res.exitCode).toBe(0);
    expect(res.timedOut).toBe(false);
    expect(res.aborted).toBeUndefined();
    expect(res.stdout).toContain("parent_done");
    expect(res.note).toBe("命令已退出，还有后台程序占着输出");
    // Returns shortly after the 2 s post-exit wait, well before the 15 s background sleep.
    expect(elapsed).toBeGreaterThanOrEqual(1_800);
    expect(elapsed).toBeLessThan(5_000);
    // Normal exit intentionally leaves the background process alive (docs/命令护栏.md).
    expect(isPidAlive(bgPid)).toBe(true);

    // Explicit cleanup and zero-leak verification.
    forceKillPid(bgPid);
    await new Promise((r) => setTimeout(r, 100));
    expect(isPidAlive(bgPid)).toBe(false);
  });

  it("lets the background process it leaves behind go on printing", async () => {
    const dir = makeTempDir();
    const pidFile = path.join(dir, "bg.pid");
    // A pipe closed at our end makes its next line fail, which ends most programs.
    const script = writeBgScript(dir, "bg-chatty.cjs", 15_000);
    writeFileSync(script, `${readFileSync(script, "utf8")}\nsetInterval(() => console.log("log line"), 50);`);

    const res = await execProjectCommand(new PolicyEngine(), {
      guard: "none",
      projectRoot: dir,
      command: bgCommand(script, pidFile, "echo parent_done"),
      timeoutMs: 10_000,
      postExitWaitMs: 300,
    });
    const bgPid = await waitForPidFile(pidFile);
    leakedPids.push(bgPid);
    expect(res.note).toBe("命令已退出，还有后台程序占着输出");
    await new Promise((r) => setTimeout(r, 600));
    expect(isPidAlive(bgPid)).toBe(true);
  });

  it("returns without a note as soon as a short-lived background process closes stdout", async () => {
    const dir = makeTempDir();
    const pidFile = path.join(dir, "bg-short.pid");
    const script = writeBgScript(dir, "bg-short.cjs", 250);

    const started = Date.now();
    const res = await execProjectCommand(new PolicyEngine(), {
      guard: "none",
      projectRoot: dir,
      command: bgCommand(script, pidFile, "echo parent_done"),
      timeoutMs: 20_000,
      postExitWaitMs: 15_000,
    });
    const elapsed = Date.now() - started;

    const bgPid = readPidFile(pidFile);
    if (bgPid !== null) leakedPids.push(bgPid);

    expect(res.executed).toBe(true);
    expect(res.exitCode).toBe(0);
    expect(res.timedOut).toBe(false);
    expect(res.stdout).toContain("parent_done");
    expect(res.stdout).toContain("bg_late_done");
    expect(res.note).toBeUndefined();
    expect(elapsed).toBeLessThan(10_000);
  });

  it("returns on time after an 8s timeout even when a detached descendant holds stdout open", async () => {
    const dir = makeTempDir();
    const pidFile = path.join(dir, "bg-timeout.pid");
    const bgScript = writeBgScript(dir, "bg-timeout.cjs", 20_000, "bg_alive\n");
    const parentScript = path.join(dir, "parent-timeout.cjs");
    writeFileSync(
      parentScript,
      [
        'const { spawn } = require("node:child_process");',
        "const child = spawn(process.execPath, [process.argv[2], process.argv[3]], {",
        '  detached: true, stdio: ["ignore", 1, 2], windowsHide: true',
        "});",
        "child.unref();",
        "setTimeout(() => {}, 20000);",
      ].join("\n"),
      "utf8",
    );

    const started = Date.now();
    const res = await execProjectCommand(new PolicyEngine(), {
      guard: "none",
      projectRoot: dir,
      command: `${JSON.stringify(process.execPath)} ${JSON.stringify(parentScript)} ${JSON.stringify(bgScript)} ${JSON.stringify(pidFile)}`,
      // Stopping the command also ends the program on Windows: it needs time to report before that.
      timeoutMs: 8_000,
    });
    const elapsed = Date.now() - started;

    const bgPid = await waitForPidFile(pidFile);
    leakedPids.push(bgPid);

    expect(res.executed).toBe(true);
    expect(res.timedOut).toBe(true);
    expect(res.note).toBeUndefined();
    // Must return within 3 s after the 8 s timeout, never hanging for 20 s.
    expect(elapsed).toBeGreaterThanOrEqual(7_800);
    expect(elapsed).toBeLessThan(11_000);

    forceKillPid(bgPid);
    await new Promise((r) => setTimeout(r, 100));
    expect(isPidAlive(bgPid)).toBe(false);
  });

  it("returns on time after an abort even when a detached descendant holds stdout open", async () => {
    const dir = makeTempDir();
    const pidFile = path.join(dir, "bg-abort.pid");
    const bgScript = writeBgScript(dir, "bg-abort.cjs", 20_000, "bg_alive\n");
    const parentScript = path.join(dir, "parent-abort.cjs");
    writeFileSync(
      parentScript,
      [
        'const { spawn } = require("node:child_process");',
        "const child = spawn(process.execPath, [process.argv[2], process.argv[3]], {",
        '  detached: true, stdio: ["ignore", 1, 2], windowsHide: true',
        "});",
        "child.unref();",
        "setTimeout(() => {}, 20000);",
      ].join("\n"),
      "utf8",
    );

    const controller = new AbortController();
    const running = execProjectCommand(new PolicyEngine(), {
      guard: "none",
      projectRoot: dir,
      command: `${JSON.stringify(process.execPath)} ${JSON.stringify(parentScript)} ${JSON.stringify(bgScript)} ${JSON.stringify(pidFile)}`,
      timeoutMs: 20_000,
      signal: controller.signal,
    });
    // Stop only once the program holds stdout: on Windows stopping ends it, started or not.
    const bgPid = await waitForPidFile(pidFile);
    leakedPids.push(bgPid);

    const stopped = Date.now();
    controller.abort();
    const res = await running;
    const elapsed = Date.now() - stopped;

    expect(res.executed).toBe(true);
    expect(res.aborted).toBe(true);
    expect(res.timedOut).toBe(false);
    expect(res.note).toBeUndefined();
    expect(elapsed).toBeLessThan(3_000);

    forceKillPid(bgPid);
    await new Promise((r) => setTimeout(r, 100));
    expect(isPidAlive(bgPid)).toBe(false);
  });

  it.each(["timeout", "abort"])(
    "returns on time after %s even when an orphaned descendant survives tree-kill holding stdout",
    async (stop) => {
      const dir = makeTempDir();
      const pidFile = path.join(dir, "bg-orphan.pid");
      const bgScript = writeBgScript(dir, "bg-orphan.cjs", 20_000, "orphan_alive\n");
      // Intermediate process spawns bgScript and exits immediately so bgScript's parent PID is dead
      // and `taskkill /pid <parent> /t /f` cannot reach it while it still holds stdout open.
      const middleScript = path.join(dir, "middle-orphan.cjs");
      writeFileSync(
        middleScript,
        [
          'const { spawn } = require("node:child_process");',
          "const child = spawn(process.execPath, [process.argv[2], process.argv[3]], {",
          '  detached: true, stdio: ["ignore", 1, 2], windowsHide: true',
          "});",
          "child.unref();",
          "process.exit(0);",
        ].join("\n"),
        "utf8",
      );
      const parentScript = path.join(dir, "parent-orphan.cjs");
      writeFileSync(
        parentScript,
        [
          'const { spawnSync } = require("node:child_process");',
          'spawnSync(process.execPath, [process.argv[2], process.argv[3], process.argv[4]], { stdio: "inherit", windowsHide: true });',
          'require("node:fs").writeFileSync(process.argv[5], "");',
          "setTimeout(() => {}, 20000);",
        ].join("\n"),
        "utf8",
      );

      const orphanedFile = path.join(dir, "orphaned");
      const controller = new AbortController();
      // A timeout cannot be fired from here: it has to leave the programs time to get there.
      const timeoutMs = stop === "timeout" ? 8_000 : 20_000;
      let stopped = Date.now() + timeoutMs;
      const running = execProjectCommand(new PolicyEngine(), {
        guard: "none",
        projectRoot: dir,
        command: [process.execPath, parentScript, middleScript, bgScript, pidFile, orphanedFile]
          .map((part) => JSON.stringify(part))
          .join(" "),
        timeoutMs,
        signal: controller.signal,
      });
      if (stop === "abort") {
        leakedPids.push(await waitForPidFile(pidFile));
        await vi.waitUntil(() => existsSync(orphanedFile), { timeout: 8_000 });
        stopped = Date.now();
        controller.abort();
      }
      const res = await running;
      const elapsed = Date.now() - stopped;
      const bgPid = await waitForPidFile(pidFile);
      leakedPids.push(bgPid);

      expect(existsSync(orphanedFile)).toBe(true);
      expect(res.executed).toBe(true);
      expect(res.timedOut).toBe(stop === "timeout");
      expect(res.aborted).toBe(stop === "abort" ? true : undefined);
      expect(res.note).toBeUndefined();
      expect(elapsed).toBeLessThan(3_000);
      expect(isPidAlive(bgPid)).toBe(true);

      forceKillPid(bgPid);
      await new Promise((r) => setTimeout(r, 100));
      expect(isPidAlive(bgPid)).toBe(false);
    },
  );

  it("cancels the post-exit wait immediately when aborted after the parent exited", async () => {
    const dir = makeTempDir();
    const pidFile = path.join(dir, "bg-post-abort.pid");
    const script = writeBgScript(dir, "bg-post-abort.cjs", 15_000);

    const controller = new AbortController();
    const running = execProjectCommand(new PolicyEngine(), {
      guard: "none",
      projectRoot: dir,
      command: bgCommand(script, pidFile, "echo parent_done"),
      timeoutMs: 20_000,
      // Longer than the program can take to start, so the wait is still on when it is aborted.
      postExitWaitMs: 15_000,
      signal: controller.signal,
    });
    const bgPid = await waitForPidFile(pidFile);
    leakedPids.push(bgPid);
    // The shell only prints a word after starting it.
    await new Promise((r) => setTimeout(r, 300));

    const stopped = Date.now();
    controller.abort();
    const res = await running;
    const elapsed = Date.now() - stopped;

    expect(res.executed).toBe(true);
    expect(res.aborted).toBe(true);
    expect(res.note).toBeUndefined();
    // Aborting during the post-exit wait destroys pipes immediately instead of waiting for tree-kill + drain.
    expect(elapsed).toBeLessThan(450);

    forceKillPid(bgPid);
    await new Promise((r) => setTimeout(r, 100));
    expect(isPidAlive(bgPid)).toBe(false);
  });
});

describe("execProjectCommand: head 30% + tail 70% output cap", { timeout: 30_000 }, () => {
  it("preserves both the beginning and the ending FATAL error in 300 KB output within maxOutputBytes", async () => {
    const dir = makeTempDir();
    const script = path.join(dir, "emit-300k.cjs");
    writeFileSync(
      script,
      [
        'process.stdout.write("HEAD_START_300K\\n");',
        'const line = "progress step ok 0123456789abcdef0123456789abcdef\\n";',
        "for (let i = 0; i < 6200; i++) process.stdout.write(line);",
        'process.stdout.write("FATAL: missing footprint for U1\\n");',
      ].join("\n"),
      "utf8",
    );

    const maxOutputBytes = 4_096;
    const res = await execProjectCommand(new PolicyEngine(), {
      guard: "none",
      projectRoot: dir,
      command: `${JSON.stringify(process.execPath)} ${JSON.stringify(script)}`,
      maxOutputBytes,
    });

    expect(res.executed).toBe(true);
    expect(res.exitCode).toBe(0);
    expect(Buffer.byteLength(res.stdout, "utf8")).toBeLessThanOrEqual(maxOutputBytes);
    expect(res.stdout.startsWith("HEAD_START_300K\n")).toBe(true);
    expect(res.stdout).toContain("[已省略 ");
    expect(res.stdout).toContain(" 字节]");
    expect(res.stdout.trimEnd().endsWith("FATAL: missing footprint for U1")).toBe(true);
  });

  it("keeps the ending FATAL error in 50 MB output within default 256 KB cap", async () => {
    const dir = makeTempDir();
    const script = path.join(dir, "emit-50m.cjs");
    writeFileSync(
      script,
      [
        'process.stdout.write("HEAD_START_50M\\n");',
        'const block = "x".repeat(65535) + "\\n";',
        "for (let i = 0; i < 800; i++) process.stdout.write(block);",
        'process.stdout.write("FATAL: 50MB_END_MARKER\\n");',
      ].join("\n"),
      "utf8",
    );

    const res = await execProjectCommand(new PolicyEngine(), {
      guard: "none",
      projectRoot: dir,
      command: `${JSON.stringify(process.execPath)} ${JSON.stringify(script)}`,
    });

    expect(res.executed).toBe(true);
    expect(res.exitCode).toBe(0);
    expect(Buffer.byteLength(res.stdout, "utf8")).toBeLessThanOrEqual(256 * 1024);
    expect(res.stdout.startsWith("HEAD_START_50M\n")).toBe(true);
    expect(res.stdout).toContain("[已省略 ");
    expect(res.stdout.trimEnd().endsWith("FATAL: 50MB_END_MARKER")).toBe(true);
  });

  it("enforces head ~30% / tail ~70%, exact untruncated boundaries, tiny maxBytes, emoji, and GBK expansion", () => {
    const loneSurrogate = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

    // Exact boundary stays verbatim without omission marker.
    const exact = new BoundedOutputBuffer(12);
    exact.push(Buffer.from("123456789012", "utf8"));
    expect(exact.finalize(null)).toBe("123456789012");

    // Head ~30% and tail ~70% split.
    const ratioBuf = new BoundedOutputBuffer(1_000);
    ratioBuf.push(Buffer.from("H".repeat(2_000) + "T".repeat(2_000), "utf8"));
    const ratioOut = ratioBuf.finalize(null);
    expect(Buffer.byteLength(ratioOut, "utf8")).toBeLessThanOrEqual(1_000);
    const markerIdx = ratioOut.indexOf("\n... [已省略 ");
    const markerEnd = ratioOut.indexOf(" ...\n", markerIdx) + " ...\n".length;
    const headLen = Buffer.byteLength(ratioOut.slice(0, markerIdx), "utf8");
    const tailLen = Buffer.byteLength(ratioOut.slice(markerEnd), "utf8");
    expect(headLen).toBeGreaterThan(250);
    expect(headLen).toBeLessThan(330);
    expect(tailLen).toBeGreaterThan(600);
    expect(tailLen).toBeLessThan(720);

    // Multi-byte UTF-8 (3-byte CJK + 4-byte emoji) across tiny and moderate maxBytes.
    const multiPayload = Buffer.from(`头🚀${"电路板⚡".repeat(400)}FATAL🚀尾`, "utf8");
    for (const limit of [0, 1, 2, 3, 10, 29, 50, 100, 200]) {
      const buf = new BoundedOutputBuffer(limit);
      buf.push(multiPayload);
      const out = buf.finalize(null);
      expect(Buffer.byteLength(out, "utf8")).toBeLessThanOrEqual(limit);
      expect(out).not.toContain("\uFFFD");
      expect(loneSurrogate.test(out)).toBe(false);
      if (limit === 200) {
        expect(out.startsWith("头🚀")).toBe(true);
        expect(out).toContain("[已省略 ");
        expect(out.endsWith("FATAL🚀尾")).toBe(true);
      }
    }

    // GBK -> UTF-8 expansion (800 raw GBK bytes <= 1000 cap, expands to 1200 UTF-8 bytes > 1000 cap).
    // "电" in GBK is 0xB5 0xE7, "容" is 0xC8 0xDD.
    const gbkDecoder = new TextDecoder("gbk");
    const gbkChunk = Buffer.concat([
      Buffer.from("HEAD:", "ascii"),
      Buffer.from(Array.from({ length: 390 }, () => [0xb5, 0xe7]).flat()),
      Buffer.from(":TAIL", "ascii"),
    ]);
    expect(gbkChunk.length).toBeLessThan(1_000);
    const gbkBuf = new BoundedOutputBuffer(1_000);
    gbkBuf.push(gbkChunk);
    const gbkOut = gbkBuf.finalize(gbkDecoder);
    expect(Buffer.byteLength(gbkOut, "utf8")).toBeLessThanOrEqual(1_000);
    expect(gbkOut.startsWith("HEAD:电")).toBe(true);
    expect(gbkOut).toContain("[已省略 ");
    expect(gbkOut.endsWith("电:TAIL")).toBe(true);
    expect(gbkOut).not.toContain("\uFFFD");

    // UTF-8 CJK output decoded with a Windows GBK fallback decoder must still recognize UTF-8 even
    // when headRawBudget or tailRawBudget cuts mid-character (otherwise the whole line falls back to GBK mojibake).
    const utf8SingleLine = Buffer.from(`头${"电路板".repeat(200)}FATAL尾`, "utf8");
    for (const limit of [200, 201, 202, 203, 204, 205]) {
      const buf = new BoundedOutputBuffer(limit);
      buf.push(utf8SingleLine);
      const out = buf.finalize(gbkDecoder);
      expect(Buffer.byteLength(out, "utf8")).toBeLessThanOrEqual(limit);
      expect(out.startsWith("头电路")).toBe(true);
      expect(out.endsWith("电路板FATAL尾")).toBe(true);
      expect(out).not.toContain("\uFFFD");
    }
  });

  it("streams 50 MB through BoundedOutputBuffer with bounded memory", () => {
    const buf = new BoundedOutputBuffer(256 * 1024);
    const block = Buffer.alloc(64 * 1024, "a");
    buf.push(Buffer.from("START_50M\n", "utf8"));
    const beforeHeap = process.memoryUsage().heapUsed;
    for (let i = 0; i < 800; i++) {
      buf.push(block);
    }
    buf.push(Buffer.from("\nFATAL_50M\n", "utf8"));
    const afterHeap = process.memoryUsage().heapUsed;
    const out = buf.finalize(null);
    expect(buf.rawBytes).toBeGreaterThan(50 * 1024 * 1024);
    expect(Buffer.byteLength(out, "utf8")).toBeLessThanOrEqual(256 * 1024);
    expect(out.startsWith("START_50M\n")).toBe(true);
    expect(out.endsWith("\nFATAL_50M\n")).toBe(true);
    // Streaming ring buffer must not retain 50 MB on the heap.
    expect(afterHeap - beforeHeap).toBeLessThan(15 * 1024 * 1024);
  });
});

describe("decodeMixedLines: line-by-line UTF-8 + GBK decoding with neighbor context", () => {
  const gbk = new TextDecoder("gbk");

  // GBK byte sequences for hardware terms whose bytes are also valid 2-byte UTF-8:
  const GBK_BYTES: Record<string, Buffer> = {
    电容: Buffer.from([0xb5, 0xe7, 0xc8, 0xdd]), // invalid UTF-8 (definite legacy)
    电阻: Buffer.from([0xb5, 0xe7, 0xd7, 0xe8]), // invalid UTF-8 (definite legacy)
    电感: Buffer.from([0xb5, 0xe7, 0xb8, 0xd0]), // invalid UTF-8 (definite legacy)
    目录: Buffer.from([0xc4, 0xbf, 0xc2, 0xbc]), // valid UTF-8 "Ŀ¼" (ambiguous)
    芯片: Buffer.from([0xd0, 0xbe, 0xc6, 0xac]), // valid UTF-8 "оƬ" (ambiguous)
    丝印: Buffer.from([0xcb, 0xbf, 0xd3, 0xa1]), // valid UTF-8 "˿ӡ" (ambiguous)
    铜皮: Buffer.from([0xcd, 0xad, 0xc6, 0xa4]), // valid UTF-8 "ͭƤ" (ambiguous)
    模式: Buffer.from([0xc4, 0xa3, 0xca, 0xbd]), // valid UTF-8 "ģʽ" (ambiguous)
    停止: Buffer.from([0xcd, 0xa3, 0xd6, 0xb9]), // valid UTF-8 "ֹͣ" (ambiguous)
  };

  it("decodes mixed UTF-8 and GBK lines while preserving exact CRLF and LF endings", () => {
    const buf = Buffer.concat([
      Buffer.from("电阻 R1 = 10kΩ\r\n", "utf8"),
      GBK_BYTES.电容 as Buffer,
      Buffer.from(" C1 = 100nF\r\n", "ascii"),
      Buffer.from("电感 L1 = 4.7 µF\n", "utf8"),
      GBK_BYTES.电感 as Buffer,
      Buffer.from(" OK\n", "ascii"),
    ]);
    expect(decodeMixedLines(buf, gbk)).toBe(
      "电阻 R1 = 10kΩ\r\n电容 C1 = 100nF\r\n电感 L1 = 4.7 µF\n电感 OK\n",
    );
  });

  it("resolves all 6 GBK-as-UTF-8 false-positive hardware terms using nearest neighbor context", () => {
    for (const term of ["目录", "芯片", "丝印", "铜皮", "模式", "停止"] as const) {
      const termBytes = GBK_BYTES[term] as Buffer;
      // Preceded by definite GBK line
      const afterGbk = Buffer.concat([GBK_BYTES.电容 as Buffer, Buffer.from("\r\n"), termBytes]);
      expect(decodeMixedLines(afterGbk, gbk), `after GBK: ${term}`).toBe(`电容\r\n${term}`);

      // Followed by definite GBK line
      const beforeGbk = Buffer.concat([termBytes, Buffer.from("\n"), GBK_BYTES.电阻 as Buffer]);
      expect(decodeMixedLines(beforeGbk, gbk), `before GBK: ${term}`).toBe(`${term}\n电阻`);
    }

    // Closer definite neighbor wins: line 1 ("芯片") is dist 1 from legacy line 0, dist 2 from utf8 line 3.
    const closerLegacy = Buffer.concat([
      GBK_BYTES.电阻 as Buffer,
      Buffer.from("\n"),
      GBK_BYTES.芯片 as Buffer,
      Buffer.from("\nok\n"),
      Buffer.from("板子\n", "utf8"),
    ]);
    expect(decodeMixedLines(closerLegacy, gbk)).toBe("电阻\n芯片\nok\n板子\n");

    // Tie between legacy (dist 1) and utf8_strong (dist 1) preserves UTF-8.
    const tie = Buffer.concat([
      GBK_BYTES.电阻 as Buffer,
      Buffer.from("\ncafé\n", "utf8"),
      Buffer.from("板子\n", "utf8"),
    ]);
    expect(decodeMixedLines(tie, gbk)).toBe("电阻\ncafé\n板子\n");
  });

  it("preserves genuine UTF-8 technical symbols next to GBK lines and standalone UTF-8 Latin", () => {
    const surroundedTech = Buffer.concat([
      GBK_BYTES.电容 as Buffer,
      Buffer.from("\n4.7 µF\n10 kΩ\n25 °C\n±5%\n3×3 mm\n", "utf8"),
      GBK_BYTES.电感 as Buffer,
      Buffer.from("\n", "ascii"),
    ]);
    expect(decodeMixedLines(surroundedTech, gbk)).toBe("电容\n4.7 µF\n10 kΩ\n25 °C\n±5%\n3×3 mm\n电感\n");

    expect(decodeMixedLines(Buffer.from("café\n", "utf8"), gbk)).toBe("café\n");
  });

  it("handles mid-character cut boundaries cleanly for both UTF-8 and GBK", () => {
    const utf8 = Buffer.from("电阻R1", "utf8"); // "电" = E7 94 B5, "阻" = E9 98 BB
    // End cut after 2 bytes of "阻"
    expect(decodeMixedLines(utf8.subarray(0, 5), gbk, { trimEndCut: true })).toBe("电");
    expect(decodeMixedLines(utf8.subarray(0, 5), null, { trimEndCut: true })).toBe("电");
    // Start cut at 2nd byte of "电"
    expect(decodeMixedLines(utf8.subarray(1), gbk, { trimStartCut: true })).toBe("阻R1");
    expect(decodeMixedLines(utf8.subarray(1), null, { trimStartCut: true })).toBe("阻R1");

    // GBK end cut with dangling lead byte (0xB5 0xE7 0xC8 -> "电" + half of "容")
    const gbkCutEnd = Buffer.from([0xb5, 0xe7, 0xc8]);
    expect(decodeMixedLines(gbkCutEnd, gbk, { trimEndCut: true })).toBe("电");

    // GBK start cut where byte 0 is 0xB5 (valid GBK lead byte of "电", which also has UTF-8 continuation bits 10xxxxxx!)
    const gbkStartWithB5 = Buffer.from([0xb5, 0xe7, 0xc8, 0xdd]);
    expect(decodeMixedLines(gbkStartWithB5, gbk, { trimStartCut: true })).toBe("电容");
  });
});

// Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
describe("execProjectCommand: mixed UTF-8 and Windows OEM code page output", { timeout: 30_000 }, () => {
  it.runIf(hiddenConsoleCodePage === 936)(
    "decodes cmd GBK lines and Python UTF-8 lines cleanly in the same command output",
    async () => {
      const dir = makeTempDir();
      const res = await execProjectCommand(new PolicyEngine(), {
        guard: "none",
        projectRoot: dir,
        command: `echo 目录 & echo 电容 & python -c "print('电阻 R1 4.7µF')"`,
      });
      expect(res.executed).toBe(true);
      expect(res.stdout).toContain("电容");
      expect(res.stdout).toContain("目录");
      expect(res.stdout).toContain("电阻 R1 4.7µF");
      expect(res.stdout).not.toContain("\uFFFD");
    },
  );
});
