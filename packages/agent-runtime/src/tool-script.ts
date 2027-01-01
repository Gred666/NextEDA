// `run_tool_script`: the model writes a script that calls many tools, and only what the script returns enters
// the conversation. The script runs in a sandbox thread (script-worker.ts); every call it makes comes back
// here and goes the way a direct call goes.
import { Worker } from "node:worker_threads";
import type { ToolCallBlock, ToolResultBlock, ToolSpec } from "./models/types.js";
import { SEARCH_TOOLS_TOOL_NAME } from "./tool-disclosure.js";
import { READ_TOOL_OUTPUT_TOOL_NAME } from "./tool-output.js";

/** The result of a call that the turn was stopped before. */
export const NOT_STARTED = "Cancelled by user (AbortSignal).";

export const TOOL_SCRIPT_TOOL_NAME = "run_tool_script";

export const TOOL_SCRIPT_SPEC: ToolSpec = {
  name: TOOL_SCRIPT_TOOL_NAME,
  description: [
    "Run JavaScript that calls your tools, so that loops, filtering and many calls happen outside the conversation: only what you `return` or `console.log` comes back.",
    "Use it for many calls (one check over many files or parts) or large results to sift; for one or two calls, call the tool directly.",
    "`await tools.call(name, args)` gives a tool's result (parsed if JSON, else text) and throws if the call fails or is refused; `tools.list()` gives names and schemas.",
    "You do not know a result's shape before you have seen it: call the tool once directly first. Reading a field a result does not have throws; test an optional one with `'name' in obj` (destructuring defaults and `?.` on it throw too).",
    "Confirmations and read-only limits apply to each call as usual. Subagents and read_tool_output cannot be called. There are no files, network, timers or modules.",
    "Limits: 200 calls, 10 minutes. Read-only calls run together under Promise.all.",
  ].join(" "),
  input_schema: {
    type: "object",
    required: ["code", "purpose"],
    properties: {
      code: { type: "string", description: "The body of an async function." },
      purpose: {
        type: "string",
        description: "One short sentence in the user's language, shown to them.",
      },
    },
    additionalProperties: false,
  },
};

/** A script cannot delegate, start a script, search deferred tools, or page through saved output. */
export const NOT_CALLABLE_FROM_SCRIPT: ReadonlySet<string> = new Set([
  "delegate_subagent",
  TOOL_SCRIPT_TOOL_NAME,
  READ_TOOL_OUTPUT_TOOL_NAME,
  SEARCH_TOOLS_TOOL_NAME,
]);

export interface ToolScriptLimits {
  calls: number;
  /** The VM's own memory. */
  memoryBytes: number;
  /** Computing without waiting for a call. */
  computeMs: number;
  /** The whole script, without the time a person takes to answer a card. */
  totalMs: number;
  /** Of `console.log` output, and of the return value. */
  outputChars: number;
}

export const TOOL_SCRIPT_LIMITS: ToolScriptLimits = {
  calls: 200,
  memoryBytes: 64 * 1024 * 1024,
  computeMs: 5_000,
  totalMs: 10 * 60 * 1000,
  outputChars: 100_000,
};

const PARALLEL_CALLS = 8;
const LISTED_ARGS_CHARS = 200;
/**
 * Arguments beyond what a model could write itself are refused: they are searched for keys on the
 * assistant's own thread, which a script's 64 MB string would hold up.
 */
const MAX_ARGS_CHARS = 1_000_000;

export interface SandboxData {
  code: string;
  specs: ToolSpec[];
  memoryBytes: number;
  outputChars: number;
  maxArgsChars: number;
}
export type ToSandbox = { id: number; ok: boolean; text: string };
export type FromSandbox =
  | { type: "busy" }
  | { type: "idle" }
  | { type: "log"; line: string }
  | { type: "call"; id: number; name: string; args: string; oversized?: true }
  | { type: "done"; value?: string; error?: string };

/** What an inner call knows of the script it is made from. */
export interface InScript {
  parentCallId: string;
  /** Words the runtime adds to a result for the model; the script's own result carries them. */
  note(text: string): void;
  /** The call did not run. */
  blocked(): void;
  /** The script ended by itself: a card still open for this call is closed. */
  withdrawn: AbortSignal;
}

export interface ToolScriptOptions {
  call: ToolCallBlock;
  parentCallId: string;
  /** What `tools.list()` answers and `tools.call` accepts. */
  tools: readonly ToolSpec[];
  /** Runs one call as a direct call runs; rejects only as a direct call would. */
  invoke(call: ToolCallBlock, script: InScript, signal: AbortSignal): Promise<ToolResultBlock>;
  /** Only reads, so it may run beside other reads; anything else runs alone, in the order called. */
  readsOnly(name: string): boolean;
  /** Applied to everything that goes into the VM: a script could re-encode a key past the output's redaction. */
  redact(text: string): string;
  /** Total time people have spent answering cards so far. */
  waitedMs(): number;
  signal?: AbortSignal;
  limits?: Partial<ToolScriptLimits>;
}

interface Record_ {
  name: string;
  args: string;
  changes: boolean;
  state: "queued" | "running" | "ok" | "failed" | "blocked" | "unknown";
  why?: string;
}

export async function runToolScript(options: ToolScriptOptions): Promise<{ text: string; isError: boolean }> {
  const limits = { ...TOOL_SCRIPT_LIMITS, ...options.limits };
  const code = options.call.arguments.code;
  if (typeof code !== "string") return { text: "`code` must be a string.", isError: true };
  if (options.signal?.aborted) return { text: NOT_STARTED, isError: true };

  const callable = new Map(
    options.tools.filter((t) => !NOT_CALLABLE_FROM_SCRIPT.has(t.name)).map((t) => [t.name, t]),
  );
  const logs: string[] = [];
  const notes = new Set<string>();
  const records: Record_[] = [];
  let count = 0;
  /** Cancels the inner calls: the person stopped, or the script ran into a limit. */
  const stop = new AbortController();
  const withdrawn = new AbortController();
  let failure: string | undefined;
  let value = "";

  // Run from the sources (tests), Node strips the sandbox's types itself.
  const file = import.meta.url.endsWith(".ts") ? "./script-worker.ts" : "./script-worker.js";
  const worker = new Worker(new URL(file, import.meta.url), {
    workerData: {
      code,
      specs: [...callable.values()].map(({ name, description, input_schema }) => ({
        name,
        description,
        input_schema,
      })),
      memoryBytes: limits.memoryBytes,
      outputChars: limits.outputChars,
      maxArgsChars: MAX_ARGS_CHARS,
    } satisfies SandboxData,
    env: {},
    resourceLimits: { maxOldGenerationSizeMb: 256, stackSizeMb: 4 },
    stdout: true,
    stderr: true,
  });

  const queue: Array<{ record: Record_; run: () => Promise<void> }> = [];
  let running = 0;
  let alone = false;
  let drained: (() => void) | undefined;
  const next = () => {
    let head = queue[0];
    while (head && !alone && running < (head.record.changes ? 1 : PARALLEL_CALLS)) {
      queue.shift();
      running++;
      alone = head.record.changes;
      head.record.state = "running";
      void head.run().finally(() => {
        running--;
        alone = false;
        next();
      });
      head = queue[0];
    }
    if (running === 0 && queue.length === 0) drained?.();
  };

  let ended = false;
  let computing: NodeJS.Timeout | undefined;
  let finish: () => void = () => {};
  const finished = new Promise<void>((resolve) => {
    finish = () => {
      if (ended) return;
      ended = true;
      clearTimeout(computing);
      void worker.terminate();
      // Calls not started yet are not wanted any more.
      queue.length = 0;
      resolve();
    };
  });
  const cancel = (why: string) => {
    if (ended) return;
    failure ??= why;
    for (const record of records) if (record.state === "running") record.state = "unknown";
    queue.length = 0;
    stop.abort();
    finish();
  };

  const onStop = () => cancel("Stopped by the user.");
  options.signal?.addEventListener("abort", onStop, { once: true });
  const startedAt = performance.now();
  const waitedBefore = options.waitedMs();
  let total: NodeJS.Timeout | undefined;
  const checkTotal = () => {
    if (ended) return;
    const spent = performance.now() - startedAt - (options.waitedMs() - waitedBefore);
    if (spent < limits.totalMs) {
      total = setTimeout(checkTotal, limits.totalMs - spent);
      return;
    }
    withdrawn.abort();
    cancel(`It ran into the time limit of ${limits.totalMs / 1000} s.`);
  };
  checkTotal();

  /** `text` has already been through `redact`. */
  const answer = (id: number, ok: boolean, text: string) => {
    if (!ended) worker.postMessage({ id, ok, text } satisfies ToSandbox);
  };

  const runInner = async (id: number, call: ToolCallBlock, record: Record_) => {
    let blocked = false;
    const script: InScript = {
      parentCallId: options.parentCallId,
      note: (text) => notes.add(text),
      blocked: () => {
        blocked = true;
      },
      withdrawn: withdrawn.signal,
    };
    let result: { ok: boolean; text: string };
    try {
      const block = await options.invoke(call, script, stop.signal);
      result = { ok: block.is_error !== true, text: payloadOf(block, notes) };
    } catch (err) {
      result = {
        ok: false,
        text: `Tool execution error: ${err instanceof Error ? err.message : String(err)}`,
      };
    }
    if (blocked) record.state = "blocked";
    else if (record.state === "running") record.state = result.ok ? "ok" : "failed";
    // Everything a call brings back is hidden here, what the host threw included.
    const text = options.redact(result.text);
    if (!result.ok) record.why = text.split("\n", 1)[0]?.slice(0, LISTED_ARGS_CHARS);
    answer(id, result.ok, text);
  };

  const onCall = (message: Extract<FromSandbox, { type: "call" }>) => {
    if (++count > limits.calls) {
      withdrawn.abort();
      return cancel(`It ran into the limit of ${limits.calls} tool calls.`);
    }
    const { id, name } = message;
    if (message.oversized || name.length + message.args.length > MAX_ARGS_CHARS) {
      return answer(id, false, `A call's arguments may hold ${MAX_ARGS_CHARS} characters at most.`);
    }
    const record: Record_ = {
      name: options.redact(name),
      args: options.redact(message.args).slice(0, LISTED_ARGS_CHARS),
      changes: !options.readsOnly(name),
      state: "queued",
    };
    if (NOT_CALLABLE_FROM_SCRIPT.has(name)) {
      return answer(id, false, `"${name}" cannot be called from a script. Call it directly.`);
    }
    // `JSON.stringify` of a function or a symbol gives no JSON at all.
    let args: Record<string, unknown> | undefined;
    if (/^\s*\{/.test(message.args)) {
      try {
        const parsed: unknown = JSON.parse(message.args);
        if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) {
          args = parsed as Record<string, unknown>;
        }
      } catch {
        // Malformed JSON: reject cleanly instead of throwing on the worker message handler.
      }
    }
    if (!args) {
      return answer(id, false, "The arguments of a tool call must be an object.");
    }
    records.push(record);
    const inner: ToolCallBlock = {
      type: "tool_call",
      id: `${options.call.id}-${id}`,
      name,
      arguments: args,
    };
    queue.push({ record, run: () => runInner(id, inner, record) });
    next();
  };

  worker.on("message", (message: FromSandbox) => {
    if (ended) return;
    if (message.type === "busy") {
      computing = setTimeout(() => {
        withdrawn.abort();
        cancel(`It computed for ${limits.computeMs / 1000} s without finishing: an endless loop?`);
      }, limits.computeMs);
    } else if (message.type === "idle") {
      clearTimeout(computing);
    } else if (message.type === "log") {
      logs.push(message.line);
    } else if (message.type === "call") {
      onCall(message);
    } else {
      failure = message.error;
      value = message.value ?? "";
      // Nobody is left to use what an open card would allow.
      if (failure !== undefined) withdrawn.abort();
      finish();
    }
  });
  const crashed = (why: string) => {
    if (ended) return;
    withdrawn.abort();
    cancel(`The script's sandbox ${why}.`);
  };
  worker.on("error", (err) => crashed(`failed: ${err.message}`));
  worker.on("exit", (exitCode) => crashed(`exited with code ${exitCode}`));

  try {
    await finished;
    // A script that failed leaves calls that had started: their outcome is worth knowing, so wait for them.
    if (running > 0) {
      await new Promise<void>((resolve) => {
        drained = resolve;
      });
    }
  } finally {
    clearTimeout(total);
    options.signal?.removeEventListener("abort", onStop);
  }

  const parts = [...notes, ...logs];
  if (failure === undefined) {
    if (value !== "") parts.push(value);
    const missed = records.filter((r) => r.changes && (r.state === "failed" || r.state === "blocked"));
    if (missed.length > 0) parts.push(list("Calls that change things and did not succeed:", missed));
    return {
      text: parts.join("\n") || "The script finished without returning or logging anything.",
      isError: false,
    };
  }
  const done = records.filter((r) => r.changes && (r.state === "ok" || r.state === "failed"));
  const unknown = records.filter((r) => r.changes && r.state === "unknown");
  return {
    text: [
      `The script did not finish. ${failure}`,
      ...parts,
      ...(done.length > 0
        ? [list("These calls change things and had finished; do not repeat them:", done)]
        : []),
      ...(unknown.length > 0
        ? [list("These were still running (result unknown); check before repeating them:", unknown)]
        : []),
      ...(done.length + unknown.length === 0 ? ["No call that changes anything had run."] : []),
    ].join("\n"),
    isError: true,
  };
}

function list(title: string, records: readonly Record_[]): string {
  const line = (r: Record_) =>
    `- ${r.name} ${r.args}${r.state === "unknown" ? "" : r.state === "ok" ? " -> ok" : ` -> ${r.state}: ${r.why}`}`;
  return [title, ...records.map(line)].join("\n");
}

/**
 * What the script gets of a result: the tool's own text. Text added after it (links to run files, a picture
 * too large to send) goes to the model with the script's result, and pictures are only counted.
 */
function payloadOf(block: ToolResultBlock, notes: Set<string>): string {
  const [text = "", ...added] = block.blocks.flatMap((b) => (b.type === "text" ? [b.text] : []));
  for (const note of added) notes.add(note);
  const images = block.blocks.filter((b) => b.type === "image").length;
  if (images === 0) return text;
  const note = `${images} picture(s) left out: scripts cannot see them, call the tool directly to look.`;
  if (text.trimStart().startsWith("{")) {
    try {
      const parsed: unknown = JSON.parse(text);
      if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) {
        return JSON.stringify({ ...(parsed as Record<string, unknown>), imagesLeftOut: note });
      }
    } catch {
      // Text that only looks like JSON: the call itself went well.
    }
  }
  return `${text}\n${note}`;
}
