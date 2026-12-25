import { execFile, spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import path from "node:path";
import { TextDecoder } from "node:util";
import type { PolicyEngine, SideEffectCategory } from "./policy.js";

/**
 * How commands are kept from the project's records and the application's private data. On Windows
 * the host starts them under an identity those files deny (`docs/命令护栏.md`).
 */
export interface CommandGuard {
  hostBin: string;
  /** Further folders commands may neither read nor write (the application's settings and keys). */
  privateDirs?: string[];
  /** Folders commands may read and run but not change (the installed application). */
  readOnlyDirs?: string[];
  /** Other processes holding keys (the application that started this one). */
  protectPids?: number[];
  /** Variables commands do not get: the keys the application put in its own environment. */
  hiddenEnv?: string[];
}

export interface ExecCommandOptions {
  projectRoot: string;
  /**
   * Windows runs nothing without it; `"none"` says so on purpose. Other systems have no such
   * protection yet and ignore it.
   */
  guard?: CommandGuard | "none";
  cwd?: string;
  command: string;
  timeoutMs?: number;
  maxOutputBytes?: number;
  approvalEpoch?: number;
  signal?: AbortSignal;
}

export interface ExecCommandResult {
  executed: boolean;
  exitCode: number | null;
  stdout: string;
  stderr: string;
  timedOut: boolean;
  aborted?: boolean;
  blockedCategory?: SideEffectCategory;
  blockedReason?: string;
}

const DEFAULT_TIMEOUT_MS = 30_000;
/** How `nexteda-host guard-exec` says the command never started. */
const GUARD_FAILED = { exitCode: 125, prefix: "nexteda-guard:" };
/** What curl, PowerShell and cargo print when Windows' own TLS gets no credentials. */
const NO_WINDOWS_TLS =
  /SEC_E_NO_CREDENTIALS|0x8009030E|AcquireCredentialsHandle|SSL\/TLS|安全包中没有可用的凭证/i;
const TLS_HINT =
  "\n（受保护的命令里用不了 Windows 自带的加密联网，curl、PowerShell、cargo 会这样失败。改用 python、gh 或 git。）";
const MAX_TIMEOUT_MS = 2_147_483_647;
const DEFAULT_MAX_OUTPUT_BYTES = 256 * 1024;

/** WHATWG decoder labels for Windows OEM code pages that cmd builtins and PowerShell write to pipes. */
const WINDOWS_CODE_PAGE_LABELS: Readonly<Record<number, string>> = {
  866: "ibm866",
  874: "windows-874",
  932: "shift_jis",
  936: "gbk",
  949: "euc-kr",
  950: "big5",
  1250: "windows-1250",
  1251: "windows-1251",
  1252: "windows-1252",
  1253: "windows-1253",
  1254: "windows-1254",
  1255: "windows-1255",
  1256: "windows-1256",
  1257: "windows-1257",
  1258: "windows-1258",
  54936: "gb18030",
};
const UTF8_FATAL = new TextDecoder("utf-8", { fatal: true });
let windowsConsoleDecoder: Promise<TextDecoder | null> | undefined;

export function resolveContainedCwd(projectRoot: string, requestedCwd?: string): string {
  const realRoot = realpathSync(projectRoot);
  if (!requestedCwd) {
    return realRoot;
  }
  const candidate = realpathSync(path.resolve(realRoot, requestedCwd));
  const rel = path.relative(realRoot, candidate);
  if (rel === ".." || rel.startsWith(`..${path.sep}`) || path.isAbsolute(rel)) {
    throw new Error(`Working directory escapes project root: ${requestedCwd}`);
  }
  return candidate;
}

export async function execProjectCommand(
  policy: PolicyEngine,
  options: ExecCommandOptions,
): Promise<ExecCommandResult> {
  if (options.signal?.aborted) {
    return {
      executed: false,
      exitCode: null,
      stdout: "",
      stderr: "",
      timedOut: false,
      aborted: true,
      blockedReason: "Command cancelled before launch.",
    };
  }

  const auth = await policy.authorizeCommand(
    options.command,
    `Run local command in project directory: ${options.command}`,
    options.approvalEpoch,
  );
  if (!auth.approved) {
    return {
      executed: false,
      exitCode: null,
      stdout: "",
      stderr: "",
      timedOut: false,
      blockedCategory: auth.category,
      blockedReason: auth.reason ?? "Blocked by policy.",
    };
  }

  // Re-check signal after async approval handler so a cancelled command never spawns.
  if (options.signal?.aborted) {
    return {
      executed: false,
      exitCode: null,
      stdout: "",
      stderr: "",
      timedOut: false,
      aborted: true,
      blockedReason: "Command cancelled before launch.",
    };
  }

  let cwd: string;
  try {
    cwd = resolveContainedCwd(options.projectRoot, options.cwd);
  } catch (err) {
    return {
      executed: false,
      exitCode: null,
      stdout: "",
      stderr: "",
      timedOut: false,
      blockedReason: err instanceof Error ? err.message : String(err),
    };
  }

  const guarded = process.platform === "win32" && options.guard !== "none";
  if (guarded && !options.guard) {
    return {
      executed: false,
      exitCode: null,
      stdout: "",
      stderr: "",
      timedOut: false,
      blockedReason: "没有连上项目宿主，命令没法受保护，没有运行。",
    };
  }

  const rawTimeout = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const timeoutMs = Number.isFinite(rawTimeout)
    ? Math.min(MAX_TIMEOUT_MS, Math.max(1, Math.floor(rawTimeout)))
    : DEFAULT_TIMEOUT_MS;
  const rawMaxBytes = options.maxOutputBytes ?? DEFAULT_MAX_OUTPUT_BYTES;
  const maxBytes = Number.isFinite(rawMaxBytes)
    ? Math.max(0, Math.floor(rawMaxBytes))
    : DEFAULT_MAX_OUTPUT_BYTES;

  return new Promise<ExecCommandResult>((resolve, reject) => {
    // Python writes pipes in the ANSI code page (GBK on Chinese Windows) and dies on characters like "µ" it lacks.
    const env: NodeJS.ProcessEnv = { ...process.env, PYTHONIOENCODING: "utf-8" };
    const guard = guarded && options.guard !== "none" ? options.guard : undefined;
    for (const name of guard?.hiddenEnv ?? []) delete env[name];
    const spawnOptions = {
      cwd,
      env,
      detached: process.platform !== "win32",
      stdio: ["ignore", "pipe", "pipe"] as ["ignore", "pipe", "pipe"],
      windowsHide: true,
    };
    const child = guard
      ? spawn(
          guard.hostBin,
          [
            "guard-exec",
            "--project",
            options.projectRoot,
            ...(guard.privateDirs ?? []).flatMap((dir) => ["--private", dir]),
            ...(guard.readOnlyDirs ?? []).flatMap((dir) => ["--read-only", dir]),
            // This process holds the model keys too.
            ...[process.pid, ...(guard.protectPids ?? [])].flatMap((pid) => ["--protect-pid", String(pid)]),
          ],
          // The text goes in a variable so the shell gets it exactly as written.
          { ...spawnOptions, env: { ...env, NEXTEDA_GUARD_COMMAND: options.command } },
        )
      : spawn(options.command, { ...spawnOptions, shell: true });

    const stdoutChunks: Buffer[] = [];
    let stdoutBytes = 0;
    const stderrChunks: Buffer[] = [];
    let stderrBytes = 0;
    let timedOut = false;
    let aborted = false;
    let killPromise: Promise<void> | null = null;

    const terminate = (): void => {
      if (!killPromise) {
        killPromise = killProcessTree(child.pid, () => {
          try {
            child.kill("SIGKILL");
          } catch {
            // already exited
          }
        });
      }
    };

    const timer = setTimeout(() => {
      timedOut = true;
      terminate();
    }, timeoutMs);

    const onAbort = (): void => {
      aborted = true;
      terminate();
    };
    if (options.signal) {
      if (options.signal.aborted) {
        onAbort();
      } else {
        options.signal.addEventListener("abort", onAbort, { once: true });
      }
    }

    const cleanup = (): void => {
      clearTimeout(timer);
      options.signal?.removeEventListener("abort", onAbort);
    };

    child.stdout.on("data", (chunk: Buffer) => {
      if (stdoutBytes < maxBytes) {
        const take = chunk.subarray(0, maxBytes - stdoutBytes);
        stdoutChunks.push(take);
        stdoutBytes += take.length;
      }
    });
    child.stderr.on("data", (chunk: Buffer) => {
      if (stderrBytes < maxBytes) {
        const take = chunk.subarray(0, maxBytes - stderrBytes);
        stderrChunks.push(take);
        stderrBytes += take.length;
      }
    });

    child.on("error", (err) => {
      cleanup();
      if (!guard) {
        reject(err);
        return;
      }
      resolve({
        executed: false,
        exitCode: null,
        stdout: "",
        stderr: "",
        timedOut: false,
        blockedReason: `命令保护启动不了，命令没有运行：${err.message}`,
      });
    });
    child.on("close", (code) => {
      cleanup();
      const finish = async (): Promise<void> => {
        const [stdout, stderr] = await Promise.all([
          decodeCommandOutput(Buffer.concat(stdoutChunks), maxBytes),
          decodeCommandOutput(Buffer.concat(stderrChunks), maxBytes),
        ]);
        const refused = guard && code === GUARD_FAILED.exitCode && stderr.startsWith(GUARD_FAILED.prefix);
        const noTls = guard && code !== 0 && NO_WINDOWS_TLS.test(stderr + stdout);
        resolve({
          ...(refused ? { blockedReason: stderr.trim() } : {}),
          executed: !refused,
          exitCode: code,
          stdout,
          stderr: noTls ? stderr + TLS_HINT : stderr,
          timedOut,
          ...(aborted ? { aborted: true } : {}),
        });
      };
      void (killPromise ?? Promise.resolve()).finally(() => finish().catch(reject));
    });
  });
}

function killProcessTree(pid: number | undefined, fallback: () => void): Promise<void> {
  if (!pid) {
    fallback();
    return Promise.resolve();
  }
  if (process.platform === "win32") {
    return new Promise<void>((resolve) => {
      const killer = spawn("taskkill", ["/pid", String(pid), "/t", "/f"], {
        stdio: "ignore",
        windowsHide: true,
      });
      killer.on("error", () => {
        fallback();
        resolve();
      });
      killer.on("close", () => resolve());
    });
  }
  try {
    process.kill(-pid, "SIGKILL");
  } catch {
    fallback();
  }
  return Promise.resolve();
}

/**
 * cmd builtins (`dir`, `type`, `echo`) and PowerShell write pipes in the console OEM code page,
 * so on Windows output that is not valid UTF-8 is decoded with that code page instead.
 */
async function decodeCommandOutput(buf: Buffer, maxBytes: number): Promise<string> {
  if (process.platform === "win32" && buf.length > 0 && !isValidUtf8(buf)) {
    const legacy = await getWindowsConsoleDecoder();
    if (legacy) {
      return decodeTruncatedUtf8(Buffer.from(legacy.decode(buf), "utf8"), maxBytes);
    }
  }
  return decodeTruncatedUtf8(buf, maxBytes);
}

function isValidUtf8(buf: Buffer): boolean {
  try {
    UTF8_FATAL.decode(buf);
    return true;
  } catch {
    // A sequence cut at the byte cap is still UTF-8.
    for (let cut = 1; cut <= 3 && cut < buf.length; cut++) {
      try {
        UTF8_FATAL.decode(buf.subarray(0, buf.length - cut));
        return true;
      } catch {
        // keep trimming
      }
    }
    return false;
  }
}

function getWindowsConsoleDecoder(): Promise<TextDecoder | null> {
  windowsConsoleDecoder ??= new Promise((resolve) => {
    execFile("chcp.com", { windowsHide: true, encoding: "latin1" }, (err, stdout) => {
      const codePage = err ? Number.NaN : Number(/(\d+)\s*$/.exec(stdout.trim())?.[1]);
      const label = WINDOWS_CODE_PAGE_LABELS[codePage];
      resolve(label ? new TextDecoder(label) : null);
    });
  });
  return windowsConsoleDecoder;
}

/**
 * Decode a byte-capped buffer to UTF-8 without trailing incomplete multi-byte sequences,
 * ensuring `Buffer.byteLength(result, "utf8") <= maxBytes`.
 */
function decodeTruncatedUtf8(buf: Buffer, maxBytes: number): string {
  let end = Math.min(buf.length, maxBytes);
  if (end === 0) return "";
  let leadIdx = end - 1;
  while (leadIdx > 0 && ((buf[leadIdx] ?? 0) & 0xc0) === 0x80) {
    leadIdx--;
  }
  const lead = buf[leadIdx] ?? 0;
  let expectedLen = 1;
  if ((lead & 0x80) === 0) expectedLen = 1;
  else if ((lead & 0xe0) === 0xc0) expectedLen = 2;
  else if ((lead & 0xf0) === 0xe0) expectedLen = 3;
  else if ((lead & 0xf8) === 0xf0) expectedLen = 4;
  else {
    end = leadIdx;
    expectedLen = 0;
  }
  if (expectedLen > 0 && leadIdx + expectedLen > end) {
    end = leadIdx;
  }
  return buf.subarray(0, end).toString("utf8");
}
