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
}

export interface ExecCommandResult {
  executed: boolean;
  exitCode: number | null;
  stdout: string;
  stderr: string;
  timedOut: boolean;
  blockedCategory?: SideEffectCategory;
  blockedReason?: string;
}

const DEFAULT_TIMEOUT_MS = 30_000;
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

  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const maxBytes = Math.max(0, options.maxOutputBytes ?? DEFAULT_MAX_OUTPUT_BYTES);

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

    const timer = setTimeout(() => {
      timedOut = true;
      killProcessTree(child.pid, () => child.kill("SIGKILL"));
    }, timeoutMs);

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
      clearTimeout(timer);
      reject(err);
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      resolve({
        executed: true,
        exitCode: code,
        stdout: decodeTruncatedUtf8(Buffer.concat(stdoutChunks), maxBytes),
        stderr: decodeTruncatedUtf8(Buffer.concat(stderrChunks), maxBytes),
        timedOut,
      });
    });
  });
}

function killProcessTree(pid: number | undefined, fallback: () => void): void {
  if (!pid) {
    fallback();
    return;
  }
  if (process.platform === "win32") {
    const killer = spawn("taskkill", ["/pid", String(pid), "/t", "/f"], {
      stdio: "ignore",
      windowsHide: true,
    });
    killer.on("error", fallback);
    return;
  }
  try {
    process.kill(-pid, "SIGKILL");
  } catch {
    fallback();
  }
}

/**
 * Decode a byte-capped buffer to UTF-8 without trailing incomplete multi-byte sequences,
 * ensuring `Buffer.byteLength(result, "utf8") <= maxBytes`.
 */
function decodeTruncatedUtf8(buf: Buffer, maxBytes: number): string {
  let end = Math.min(buf.length, maxBytes);
  if (end === 0) return "";
  // Walk back past any trailing continuation bytes (10xxxxxx) to inspect the lead byte.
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
