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

  const cwd = resolveContainedCwd(options.projectRoot, options.cwd);
  const timeoutMs = options.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const maxBytes = options.maxOutputBytes ?? DEFAULT_MAX_OUTPUT_BYTES;

  return new Promise<ExecCommandResult>((resolve, reject) => {
    const child = spawn(options.command, {
      cwd,
      shell: true,
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });

    let stdout = "";
    let stderr = "";
    let timedOut = false;

    const timer = setTimeout(() => {
      timedOut = true;
      child.kill();
    }, timeoutMs);

    child.stdout.on("data", (chunk: Buffer) => {
      if (stdout.length < maxBytes) {
        stdout += chunk.toString("utf8").slice(0, maxBytes - stdout.length);
      }
    });
    child.stderr.on("data", (chunk: Buffer) => {
      if (stderr.length < maxBytes) {
        stderr += chunk.toString("utf8").slice(0, maxBytes - stderr.length);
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
        stdout,
        stderr,
        timedOut,
      });
    });
  });
}
