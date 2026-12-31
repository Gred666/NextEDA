import { execFile, spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import type { Socket } from "node:net";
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
  /** How long to wait for pipes to close after a normal exit before returning (default 2000 ms). */
  postExitWaitMs?: number;
  approvalEpoch?: number;
  signal?: AbortSignal;
  /** Closes the confirmation card when whatever asked for the command has ended. */
  withdrawn?: AbortSignal;
}

export interface ExecCommandResult {
  executed: boolean;
  exitCode: number | null;
  stdout: string;
  stderr: string;
  timedOut: boolean;
  aborted?: boolean;
  /** Set when the command exited normally while a background process still held stdout/stderr open. */
  note?: string;
  blockedCategory?: SideEffectCategory;
  blockedReason?: string;
}

const DEFAULT_TIMEOUT_MS = 30_000;
const POST_EXIT_PIPE_WAIT_MS = 2_000;
const POST_KILL_PIPE_WAIT_MS = 500;
const TASKKILL_TIMEOUT_MS = 2_000;
const BACKGROUND_PIPE_NOTE = "命令已退出，还有后台程序占着输出";
/** How `nexteda-host guard-exec` says the command never started. */
const GUARD_FAILED = { exitCode: 125, prefix: "nexteda-guard:" };
/** What curl, PowerShell and cargo print when Windows' own TLS gets no credentials. */
const NO_WINDOWS_TLS =
  /SEC_E_NO_CREDENTIALS|0x8009030E|AcquireCredentialsHandle|SSL\/TLS|安全包中没有可用的凭证/i;
const TLS_HINT =
  "\n（受保护的命令里用不了 Windows 自带的加密联网，curl、PowerShell、cargo 会这样失败。改用 python、gh 或 git。）";
const MAX_TIMEOUT_MS = 2_147_483_647;
const DEFAULT_MAX_OUTPUT_BYTES = 256 * 1024;
const HEAD_RATIO = 0.3;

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
/** 2-byte UTF-8 technical symbols common in hardware output; never reinterpret them as OEM code page. */
const TECH_SYMBOLS = new Set(Array.from("µμ°±×÷Ω§©®™£¥€¢¬·•"));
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
  if (options.signal?.aborted || options.withdrawn?.aborted) {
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

  const needsGuard = process.platform === "win32" && options.guard !== "none";
  const guard = needsGuard && options.guard !== "none" ? options.guard : undefined;
  const auth = await policy.authorizeCommand(
    options.command,
    `Run local command in project directory: ${options.command}`,
    options.approvalEpoch,
    options.withdrawn,
    // Below, a command given a guard runs under it or not at all, so fewer questions are safe.
    guard !== undefined,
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

  // Re-check signal and card withdrawal after async approval handler so a cancelled command never spawns.
  if (options.signal?.aborted || options.withdrawn?.aborted) {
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

  if (needsGuard && !guard) {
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
  const rawPostExitWait = options.postExitWaitMs ?? POST_EXIT_PIPE_WAIT_MS;
  const postExitWaitMs = Number.isFinite(rawPostExitWait)
    ? Math.min(MAX_TIMEOUT_MS, Math.max(0, Math.floor(rawPostExitWait)))
    : POST_EXIT_PIPE_WAIT_MS;

  return new Promise<ExecCommandResult>((resolve, reject) => {
    // Python writes pipes in the ANSI code page (GBK on Chinese Windows) and dies on characters like "µ" it lacks.
    const env: NodeJS.ProcessEnv = { ...process.env, PYTHONIOENCODING: "utf-8" };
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

    const stdoutBuf = new BoundedOutputBuffer(maxBytes);
    const stderrBuf = new BoundedOutputBuffer(maxBytes);
    let settled = false;
    let exited = false;
    let exitCode: number | null = null;
    let timedOut = false;
    let aborted = false;
    let pipesStillOpen = false;
    let killPromise: Promise<void> | null = null;
    let postExitTimer: ReturnType<typeof setTimeout> | null = null;
    let postKillTimer: ReturnType<typeof setTimeout> | null = null;

    const cleanup = (): void => {
      clearTimeout(timer);
      if (postExitTimer !== null) {
        clearTimeout(postExitTimer);
        postExitTimer = null;
      }
      if (postKillTimer !== null) {
        clearTimeout(postKillTimer);
        postKillTimer = null;
      }
      options.signal?.removeEventListener("abort", onAbort);
    };

    const destroyPipes = (): void => {
      child.stdout.removeAllListeners("data");
      child.stderr.removeAllListeners("data");
      child.stdout.destroy();
      child.stderr.destroy();
    };

    /** Stop listening but keep emptying the pipes: closed, the program left behind would fail on its next line. */
    const drainPipes = (): void => {
      for (const pipe of [child.stdout, child.stderr]) {
        pipe.removeAllListeners("data");
        pipe.resume();
        (pipe as Socket).unref();
      }
    };

    const finalize = (code: number | null): void => {
      if (settled) return;
      settled = true;
      cleanup();
      const finish = async (): Promise<void> => {
        const legacy =
          process.platform === "win32" && (stdoutBuf.hasNonAscii() || stderrBuf.hasNonAscii())
            ? await getWindowsConsoleDecoder()
            : null;
        const stdout = stdoutBuf.finalize(legacy);
        const stderr = stderrBuf.finalize(legacy);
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
          ...(pipesStillOpen && !timedOut && !aborted ? { note: BACKGROUND_PIPE_NOTE } : {}),
        });
      };
      void (killPromise ?? Promise.resolve()).finally(() => finish().catch(reject));
    };

    const terminate = (): void => {
      if (settled) return;
      if (exited) {
        destroyPipes();
        child.unref();
        finalize(exitCode);
        return;
      }
      if (!killPromise) {
        killPromise = killProcessTree(child.pid, () => {
          try {
            child.kill("SIGKILL");
          } catch {
            // already exited
          }
        });
        // Even if an escaped descendant still holds stdio pipes open after tree-kill, never hang.
        void killPromise.finally(() => {
          if (settled || postKillTimer !== null) return;
          postKillTimer = setTimeout(() => {
            if (settled) return;
            destroyPipes();
            child.unref();
            finalize(exitCode);
          }, POST_KILL_PIPE_WAIT_MS);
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

    child.stdout.on("error", () => {});
    child.stderr.on("error", () => {});
    child.stdout.on("data", (chunk: Buffer) => stdoutBuf.push(chunk));
    child.stderr.on("data", (chunk: Buffer) => stderrBuf.push(chunk));

    child.on("error", (err) => {
      if (settled) return;
      settled = true;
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

    child.on("exit", (code) => {
      exited = true;
      exitCode = code;
      clearTimeout(timer);
      if (settled || timedOut || aborted) return;
      // Normal exit intentionally keeps background services running (docs/命令护栏.md),
      // so wait briefly for pipes to drain and then detach instead of hanging forever.
      postExitTimer = setTimeout(() => {
        if (settled) return;
        pipesStillOpen = true;
        drainPipes();
        child.unref();
        finalize(exitCode);
      }, postExitWaitMs);
    });

    child.on("close", (code) => {
      finalize(code ?? exitCode);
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
      let done = false;
      const finish = (runFallback: boolean): void => {
        if (done) return;
        done = true;
        clearTimeout(killTimer);
        if (runFallback) fallback();
        resolve();
      };
      const killer = spawn("taskkill", ["/pid", String(pid), "/t", "/f"], {
        stdio: "ignore",
        windowsHide: true,
      });
      const killTimer = setTimeout(() => {
        try {
          killer.kill("SIGKILL");
        } catch {
          // ignore
        }
        finish(true);
      }, TASKKILL_TIMEOUT_MS);
      killer.on("error", () => finish(true));
      killer.on("close", (code) => finish(code !== 0));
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
 * Streaming output buffer that retains at most O(maxBytes) raw bytes in RAM: while total output
 * fits inside maxBytes it stays verbatim; once exceeded it freezes the first ~30% and maintains
 * a fixed-size circular ring for the last ~70%, guaranteeing the final UTF-8 string never exceeds
 * maxBytes and never splits multi-byte characters or surrogate pairs.
 */
export class BoundedOutputBuffer {
  private readonly maxBytes: number;
  private readonly headRawBudget: number;
  private readonly tailRawBudget: number;
  private untruncatedChunks: Buffer[] = [];
  private headBuf: Buffer | null = null;
  private tailRing: Buffer | null = null;
  private tailWritePos = 0;
  private tailFilled = 0;
  private totalRawBytes = 0;
  private truncated = false;

  constructor(maxBytes: number) {
    this.maxBytes = Math.max(0, Math.floor(maxBytes));
    this.headRawBudget = Math.floor(this.maxBytes * HEAD_RATIO);
    this.tailRawBudget = this.maxBytes - this.headRawBudget;
  }

  get rawBytes(): number {
    return this.totalRawBytes;
  }

  push(chunk: Buffer): void {
    if (chunk.length === 0) return;
    if (this.maxBytes === 0) {
      this.totalRawBytes += chunk.length;
      return;
    }
    if (!this.truncated) {
      if (this.totalRawBytes + chunk.length <= this.maxBytes) {
        this.untruncatedChunks.push(chunk);
        this.totalRawBytes += chunk.length;
        return;
      }
      this.enterTruncatedMode(chunk);
      return;
    }
    this.totalRawBytes += chunk.length;
    this.appendTail(chunk);
  }

  hasNonAscii(): boolean {
    if (!this.truncated) {
      return this.untruncatedChunks.some(containsNonAscii);
    }
    if (this.headBuf && containsNonAscii(this.headBuf)) return true;
    if (this.tailRing && this.tailFilled > 0) {
      const active =
        this.tailFilled < this.tailRing.length ? this.tailRing.subarray(0, this.tailFilled) : this.tailRing;
      return containsNonAscii(active);
    }
    return false;
  }

  finalize(legacyDecoder: TextDecoder | null): string {
    if (this.maxBytes === 0 || this.totalRawBytes === 0) return "";
    if (!this.truncated) {
      const raw = Buffer.concat(this.untruncatedChunks, this.totalRawBytes);
      const decoded = decodeMixedLines(raw, legacyDecoder);
      const utf8Bytes = Buffer.byteLength(decoded, "utf8");
      if (utf8Bytes <= this.maxBytes) return decoded;
      return assembleHeadTailUtf8(decoded, decoded, utf8Bytes, this.maxBytes);
    }
    const headRaw = this.headBuf ?? Buffer.alloc(0);
    const tailRaw = this.readTail();
    const headText = decodeMixedLines(headRaw, legacyDecoder, { trimEndCut: true });
    const tailText = decodeMixedLines(tailRaw, legacyDecoder, { trimStartCut: true });
    return assembleHeadTailUtf8(headText, tailText, this.totalRawBytes, this.maxBytes);
  }

  private enterTruncatedMode(chunk: Buffer): void {
    this.truncated = true;
    const existing = Buffer.concat(this.untruncatedChunks, this.totalRawBytes);
    this.untruncatedChunks = [];
    this.totalRawBytes += chunk.length;

    if (this.headRawBudget > 0) {
      if (existing.length >= this.headRawBudget) {
        this.headBuf = Buffer.from(existing.subarray(0, this.headRawBudget));
      } else {
        const fromChunk = this.headRawBudget - existing.length;
        this.headBuf = Buffer.concat([existing, chunk.subarray(0, fromChunk)], this.headRawBudget);
      }
    } else {
      this.headBuf = Buffer.alloc(0);
    }

    if (this.tailRawBudget > 0) {
      this.tailRing = Buffer.allocUnsafe(this.tailRawBudget);
      if (existing.length > this.headRawBudget) {
        this.appendTail(existing.subarray(this.headRawBudget));
        this.appendTail(chunk);
      } else {
        const chunkOffset = this.headRawBudget - existing.length;
        if (chunkOffset < chunk.length) {
          this.appendTail(chunk.subarray(chunkOffset));
        }
      }
    }
  }

  private appendTail(chunk: Buffer): void {
    const ring = this.tailRing;
    if (!ring || ring.length === 0 || chunk.length === 0) return;
    const cap = ring.length;
    if (chunk.length >= cap) {
      chunk.copy(ring, 0, chunk.length - cap, chunk.length);
      this.tailWritePos = 0;
      this.tailFilled = cap;
      return;
    }
    const firstPart = Math.min(chunk.length, cap - this.tailWritePos);
    chunk.copy(ring, this.tailWritePos, 0, firstPart);
    const secondPart = chunk.length - firstPart;
    if (secondPart > 0) {
      chunk.copy(ring, 0, firstPart, chunk.length);
    }
    this.tailWritePos = (this.tailWritePos + chunk.length) % cap;
    this.tailFilled = Math.min(cap, this.tailFilled + chunk.length);
  }

  private readTail(): Buffer {
    const ring = this.tailRing;
    if (!ring || this.tailFilled === 0) return Buffer.alloc(0);
    if (this.tailFilled < ring.length) return ring.subarray(0, this.tailFilled);
    if (this.tailWritePos === 0) return ring;
    return Buffer.concat(
      [ring.subarray(this.tailWritePos), ring.subarray(0, this.tailWritePos)],
      ring.length,
    );
  }
}

export interface DecodeMixedLinesOptions {
  /** Buffer start may land in the middle of a multi-byte character (e.g. truncated tail ring). */
  trimStartCut?: boolean;
  /** Buffer end may land in the middle of a multi-byte character (e.g. truncated head buffer). */
  trimEndCut?: boolean;
}

type LineKind = "ascii" | "legacy" | "utf8_strong" | "utf8_tech" | "utf8_ambiguous";

interface ClassifiedLine {
  raw: Buffer;
  kind: LineKind;
  utf8Text?: string;
  isFirstCut: boolean;
  isLastCut: boolean;
}

/**
 * Decodes output that may mix UTF-8 lines (e.g. Python with PYTHONIOENCODING=utf-8) and Windows
 * OEM code page lines (e.g. cmd builtins, PowerShell) in the same stream. Short OEM lines whose
 * bytes accidentally form valid 2-byte UTF-8 (e.g. GBK "目录" -> "Ŀ¼") are resolved using the
 * nearest definite neighbor line while preserving genuine UTF-8 technical symbols like "µ", "Ω", "°".
 */
export function decodeMixedLines(
  buf: Buffer,
  legacyDecoder: TextDecoder | null,
  options?: DecodeMixedLinesOptions,
): string {
  if (buf.length === 0) return "";
  if (!legacyDecoder) {
    let start = 0;
    if (options?.trimStartCut) {
      while (start < 3 && start < buf.length && ((buf[start] ?? 0) & 0xc0) === 0x80) {
        start++;
      }
    }
    let end = buf.length;
    if (options?.trimEndCut && end > start) {
      for (let cut = 1; cut <= 3 && cut <= end - start; cut++) {
        if (isIncompleteUtf8Sequence(buf.subarray(end - cut, end))) {
          end -= cut;
          break;
        }
      }
    }
    return buf.subarray(start, end).toString("utf8");
  }

  const lines = splitLinesKeepNewline(buf);
  const classified: ClassifiedLine[] = new Array(lines.length);
  let hasAmbiguous = false;

  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i] as Buffer;
    const isFirstCut = Boolean(options?.trimStartCut) && i === 0;
    const isLastCut = Boolean(options?.trimEndCut) && i === lines.length - 1;
    if (!containsNonAscii(raw)) {
      classified[i] = { raw, kind: "ascii", utf8Text: raw.toString("ascii"), isFirstCut, isLastCut };
      continue;
    }
    const utf8Text = tryDecodeUtf8Line(raw, isFirstCut, isLastCut);
    if (utf8Text === null) {
      classified[i] = { raw, kind: "legacy", isFirstCut, isLastCut };
      continue;
    }
    const kind = classifyUtf8Text(utf8Text);
    if (kind === "utf8_ambiguous") hasAmbiguous = true;
    classified[i] = { raw, kind, utf8Text, isFirstCut, isLastCut };
  }

  let prevDefIdx: Int32Array | null = null;
  let nextDefIdx: Int32Array | null = null;
  if (hasAmbiguous) {
    prevDefIdx = new Int32Array(classified.length);
    nextDefIdx = new Int32Array(classified.length);
    let lastDef = -1;
    for (let i = 0; i < classified.length; i++) {
      prevDefIdx[i] = lastDef;
      const k = classified[i]?.kind;
      if (k === "legacy" || k === "utf8_strong") lastDef = i;
    }
    let nextDef = -1;
    for (let i = classified.length - 1; i >= 0; i--) {
      nextDefIdx[i] = nextDef;
      const k = classified[i]?.kind;
      if (k === "legacy" || k === "utf8_strong") nextDef = i;
    }
  }

  const parts: string[] = new Array(classified.length);
  for (let i = 0; i < classified.length; i++) {
    const item = classified[i] as ClassifiedLine;
    if (item.kind === "legacy") {
      parts[i] = decodeLegacyLine(item.raw, legacyDecoder, item.isFirstCut, item.isLastCut);
    } else if (item.kind === "utf8_ambiguous" && prevDefIdx && nextDefIdx) {
      const p = prevDefIdx[i] as number;
      const n = nextDefIdx[i] as number;
      const prevKind = p >= 0 ? classified[p]?.kind : undefined;
      const nextKind = n >= 0 ? classified[n]?.kind : undefined;
      const useLegacy = shouldPreferLegacy(prevKind, p >= 0 ? i - p : -1, nextKind, n >= 0 ? n - i : -1);
      parts[i] = useLegacy
        ? decodeLegacyLine(item.raw, legacyDecoder, item.isFirstCut, item.isLastCut)
        : (item.utf8Text as string);
    } else {
      parts[i] = item.utf8Text as string;
    }
  }
  return parts.join("");
}

function shouldPreferLegacy(
  prevKind: LineKind | undefined,
  prevDist: number,
  nextKind: LineKind | undefined,
  nextDist: number,
): boolean {
  if (prevKind === undefined && nextKind === undefined) return false;
  if (nextKind === undefined) return prevKind === "legacy";
  if (prevKind === undefined) return nextKind === "legacy";
  if (prevDist < nextDist) return prevKind === "legacy";
  if (nextDist < prevDist) return nextKind === "legacy";
  // Equal distance: only decode as legacy when neither neighbor is definite UTF-8.
  return prevKind === "legacy" && nextKind === "legacy";
}

function splitLinesKeepNewline(buf: Buffer): Buffer[] {
  const lines: Buffer[] = [];
  let start = 0;
  for (let i = 0; i < buf.length; i++) {
    if (buf[i] === 0x0a) {
      lines.push(buf.subarray(start, i + 1));
      start = i + 1;
    }
  }
  if (start < buf.length) {
    lines.push(buf.subarray(start));
  }
  return lines;
}

function containsNonAscii(buf: Buffer): boolean {
  for (let i = 0; i < buf.length; i++) {
    if ((buf[i] ?? 0) >= 0x80) return true;
  }
  return false;
}

function isIncompleteUtf8Sequence(suffix: Buffer): boolean {
  if (suffix.length === 0 || suffix.length > 3) return false;
  const lead = suffix[0] ?? 0;
  let expectedLen = 0;
  if (lead >= 0xc2 && lead <= 0xdf) expectedLen = 2;
  else if (lead >= 0xe0 && lead <= 0xef) expectedLen = 3;
  else if (lead >= 0xf0 && lead <= 0xf4) expectedLen = 4;
  else return false;

  if (suffix.length >= expectedLen) return false;
  for (let i = 1; i < suffix.length; i++) {
    if (((suffix[i] ?? 0) & 0xc0) !== 0x80) return false;
  }
  if (suffix.length >= 2) {
    const b1 = suffix[1] ?? 0;
    if (lead === 0xe0 && b1 < 0xa0) return false;
    if (lead === 0xed && b1 >= 0xa0) return false;
    if (lead === 0xf0 && b1 < 0x90) return false;
    if (lead === 0xf4 && b1 >= 0x90) return false;
  }
  return true;
}

function tryDecodeUtf8Line(line: Buffer, isFirstCut: boolean, isLastCut: boolean): string | null {
  let start = 0;
  if (isFirstCut) {
    let skip = 0;
    while (skip < 3 && skip < line.length && ((line[skip] ?? 0) & 0xc0) === 0x80) {
      skip++;
    }
    start = skip;
  }
  const slice = start > 0 ? line.subarray(start) : line;
  try {
    return UTF8_FATAL.decode(slice);
  } catch {
    if (!isLastCut) return null;
  }
  for (let cut = 1; cut <= 3 && cut <= slice.length; cut++) {
    if (start > 0 && cut === slice.length) continue;
    if (!isIncompleteUtf8Sequence(slice.subarray(slice.length - cut))) continue;
    try {
      return UTF8_FATAL.decode(slice.subarray(0, slice.length - cut));
    } catch {
      // keep trying
    }
  }
  return null;
}

function classifyUtf8Text(text: string): Exclude<LineKind, "legacy"> {
  let hasNonAscii = false;
  let allTech = true;
  for (let i = 0; i < text.length; ) {
    const cp = text.codePointAt(i) as number;
    i += cp > 0xffff ? 2 : 1;
    if (cp < 0x80) continue;
    hasNonAscii = true;
    if (cp >= 0x0800) return "utf8_strong";
    if (!TECH_SYMBOLS.has(String.fromCodePoint(cp))) {
      allTech = false;
    }
  }
  if (!hasNonAscii) return "ascii";
  return allTech ? "utf8_tech" : "utf8_ambiguous";
}

function decodeLegacyLine(
  line: Buffer,
  legacyDecoder: TextDecoder,
  isFirstCut: boolean,
  isLastCut: boolean,
): string {
  const decoded = isLastCut
    ? new TextDecoder(legacyDecoder.encoding).decode(line, { stream: true })
    : legacyDecoder.decode(line);
  return isFirstCut ? decoded.replace(/^\uFFFD+/, "") : decoded;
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

function formatOmissionMarker(omittedBytes: number): string {
  return `\n... [已省略 ${omittedBytes} 字节] ...\n`;
}

function assembleHeadTailUtf8(
  headText: string,
  tailText: string,
  totalBytesBasis: number,
  maxBytes: number,
): string {
  if (maxBytes <= 0) return "";
  const maxMarkerBytes = Buffer.byteLength(formatOmissionMarker(Math.max(1, totalBytesBasis)), "utf8");
  if (maxBytes <= maxMarkerBytes) {
    return sliceUtf8Suffix(tailText || headText, maxBytes);
  }
  const available = maxBytes - maxMarkerBytes;
  const headBudget = Math.floor(available * HEAD_RATIO);
  const headPart = sliceUtf8Prefix(headText, headBudget);
  const headBytes = Buffer.byteLength(headPart, "utf8");
  const tailBudget = available - headBytes;
  const tailPart = sliceUtf8Suffix(tailText, tailBudget);
  const tailBytes = Buffer.byteLength(tailPart, "utf8");
  const omitted = Math.max(1, totalBytesBasis - headBytes - tailBytes);
  return `${headPart}${formatOmissionMarker(omitted)}${tailPart}`;
}

function utf8ByteLengthOfCodePoint(cp: number): number {
  if (cp <= 0x7f) return 1;
  if (cp <= 0x7ff) return 2;
  if (cp <= 0xffff) return 3;
  return 4;
}

function sliceUtf8Prefix(text: string, maxBytes: number): string {
  if (maxBytes <= 0 || text.length === 0) return "";
  let bytes = 0;
  let idx = 0;
  while (idx < text.length) {
    const cp = text.codePointAt(idx) as number;
    const step = cp > 0xffff ? 2 : 1;
    const cpBytes = utf8ByteLengthOfCodePoint(cp);
    if (bytes + cpBytes > maxBytes) break;
    bytes += cpBytes;
    idx += step;
  }
  return text.slice(0, idx);
}

function sliceUtf8Suffix(text: string, maxBytes: number): string {
  if (maxBytes <= 0 || text.length === 0) return "";
  let bytes = 0;
  let idx = text.length;
  while (idx > 0) {
    const code = text.charCodeAt(idx - 1);
    let step = 1;
    let cpBytes = 3;
    if (code >= 0xdc00 && code <= 0xdfff && idx >= 2) {
      const prev = text.charCodeAt(idx - 2);
      if (prev >= 0xd800 && prev <= 0xdbff) {
        step = 2;
        cpBytes = 4;
      }
    } else if (code <= 0x7f) {
      cpBytes = 1;
    } else if (code <= 0x7ff) {
      cpBytes = 2;
    }
    if (bytes + cpBytes > maxBytes) break;
    bytes += cpBytes;
    idx -= step;
  }
  return text.slice(idx);
}
