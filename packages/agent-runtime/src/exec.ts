import { spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import path from "node:path";
import type { PolicyEngine, SideEffectCategory } from "./policy.js";

export interface ExecCommandOptions {
  projectRoot: string;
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
const MAX_TIMEOUT_MS = 2_147_483_647;
const DEFAULT_MAX_OUTPUT_BYTES = 256 * 1024;

export function resolveContainedCwd(projectRoot: string, requestedCwd?: string): string {
  const realRoot = realpathSync(projectRoot);
  if (!requestedCwd) {
    return realRoot;
  }
  const candidate = realpathSync(path.resolve(realRoot, requestedCwd));
  const rel = path.relative(realRoot, candidate);
  if (rel.startsWith("..") || path.isAbsolute(rel)) {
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

  const rawTimeout = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const timeoutMs = Number.isFinite(rawTimeout)
    ? Math.min(MAX_TIMEOUT_MS, Math.max(1, Math.floor(rawTimeout)))
    : DEFAULT_TIMEOUT_MS;
  const rawMaxBytes = options.maxOutputBytes ?? DEFAULT_MAX_OUTPUT_BYTES;
  const maxBytes = Number.isFinite(rawMaxBytes)
    ? Math.max(0, Math.floor(rawMaxBytes))
    : DEFAULT_MAX_OUTPUT_BYTES;

  return new Promise<ExecCommandResult>((resolve, reject) => {
    const child = spawn(options.command, {
      cwd,
      shell: true,
      detached: process.platform !== "win32",
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });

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
      reject(err);
    });
    child.on("close", (code) => {
      cleanup();
      const finish = () =>
        resolve({
          executed: true,
          exitCode: code,
          stdout: decodeTruncatedUtf8(Buffer.concat(stdoutChunks), maxBytes),
          stderr: decodeTruncatedUtf8(Buffer.concat(stderrChunks), maxBytes),
          timedOut,
          ...(aborted ? { aborted: true } : {}),
        });
      if (killPromise) {
        void killPromise.finally(finish);
      } else {
        finish();
      }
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
