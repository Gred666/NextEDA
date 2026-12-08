import { spawn } from "node:child_process";
import type { CoreVersion } from "../shared/bridge";

export interface ProbeLimits {
  timeoutMs: number;
  maxBytes: number;
}

// 打印版本是瞬时的；5 秒够冷启动，超了按故障处理。输出上限防止错指到会刷屏的程序。
export const VERSION_PROBE: ProbeLimits = { timeoutMs: 5_000, maxBytes: 4_096 };

const VERSION_LINE = /^([a-z][a-z0-9-]*) (\d+\.\d+\.\d+\S*)$/;

export const MOCK_CORE = "mock";

/** 怎么拉起核心子进程 */
export interface CoreCommand {
  command: string;
  args: string[];
  env?: NodeJS.ProcessEnv;
}

/** `--core=<路径>` 指定核心可执行文件，`--core=mock` 用 mock 核心；没给或给空时返回 undefined。 */
export function coreArg(argv: readonly string[]): string | undefined {
  const hit = argv.find((a) => a.startsWith("--core="));
  const value = hit?.slice("--core=".length);
  return value ? value : undefined;
}

/** 把 `--core=` 的值变成启动命令。mock 核心是 JS 脚本，借当前进程自带的 Node 跑。 */
export function coreCommand(core: string, mockScript: string): CoreCommand {
  if (core !== MOCK_CORE) return { command: core, args: [] };
  // Electron 里 execPath 是外壳本身，要靠 ELECTRON_RUN_AS_NODE 当 Node 用；在 Node 里这个变量无影响
  return {
    command: process.execPath,
    args: [mockScript],
    env: { ...process.env, ELECTRON_RUN_AS_NODE: "1" },
  };
}

/** 跑一次核心的版本命令（参数由调用方给全）。任何异常都变成带原因的失败，不当成功。 */
export function probeVersion(core: CoreCommand, limits: ProbeLimits = VERSION_PROBE): Promise<CoreVersion> {
  return new Promise((resolve) => {
    let settled = false;
    let bytes = 0;
    let stdout = "";
    let stderr = "";
    const child = spawn(core.command, core.args, {
      env: core.env,
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });
    const finish = (result: CoreVersion): void => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (child.exitCode === null) child.kill();
      resolve(result);
    };
    const timer = setTimeout(
      () => finish({ ok: false, reason: `超时（${limits.timeoutMs} ms）` }),
      limits.timeoutMs,
    );
    const collect = (sink: "out" | "err") => (chunk: Buffer) => {
      bytes += chunk.length;
      if (bytes > limits.maxBytes) {
        finish({ ok: false, reason: `输出超过 ${limits.maxBytes} 字节` });
        return;
      }
      if (sink === "out") stdout += chunk.toString("utf8");
      else stderr += chunk.toString("utf8");
    };
    child.stdout.on("data", collect("out"));
    child.stderr.on("data", collect("err"));
    child.on("error", (err) => finish({ ok: false, reason: `启动失败：${err.message}` }));
    child.on("close", (code) => {
      if (code !== 0) {
        finish({ ok: false, reason: `退出码 ${code}：${stderr.trim() || "没有输出"}` });
        return;
      }
      const line = stdout.trim().split(/\r?\n/)[0] ?? "";
      const m = VERSION_LINE.exec(line);
      finish(m ? { ok: true, version: line } : { ok: false, reason: `看不懂的版本输出：${line || "空"}` });
    });
  });
}
