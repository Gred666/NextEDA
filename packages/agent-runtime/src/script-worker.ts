// The sandbox of `run_tool_script` (tool-script.ts): a QuickJS VM in a thread of its own, with nothing in it
// but `tools` and `console`. It only computes; the calls are run by the thread that started it.
// Tests load this file as TypeScript, so it imports nothing of ours at run time.
import { type MessagePort, parentPort, workerData } from "node:worker_threads";
import variant from "@jitl/quickjs-singlefile-mjs-release-sync";
import { newQuickJSWASMModuleFromVariant, type QuickJSDeferredPromise } from "quickjs-emscripten-core";
import type { FromSandbox, SandboxData, ToSandbox } from "./tool-script.js";

/**
 * Runs inside the VM. Takes the host functions as arguments, so the script cannot reach them by name, and
 * keeps its own references to the built-ins it bounds output with.
 */
const BOOT = `(specs, maxChars, call, log) => {
  const { stringify, parse } = JSON;
  const apply = Reflect.apply;
  const slice = String.prototype.slice;
  const map = Array.prototype.map;
  const join = Array.prototype.join;
  const then = Promise.prototype.then;
  const catch_ = Promise.prototype.catch;
  const cut = (s) => s.length > maxChars ? apply(slice, s, [0, maxChars]) + "\\n[output cut at " + maxChars + " of " + s.length + " characters]" : s;
  // A guessed field name must fail loudly: read as undefined, a check over it silently passes.
  const strict = (value) => value === null || typeof value !== "object" ? value : new Proxy(value, {
    get(target, key, receiver) {
      if (typeof key === "symbol" || key in target || key === "then" || key === "toJSON" || (Array.isArray(target) && /^(0|[1-9][0-9]*)$/.test(key))) return Reflect.get(target, key, receiver);
      const has = Array.isArray(target) ? "an array of " + target.length : "an object with the fields: " + (Object.keys(target).slice(0, 40).join(", ") || "(none)");
      throw new TypeError("No field " + stringify(key) + " in " + has + ". To test for an optional field use " + stringify(key) + " in obj.");
    },
  });
  const read = (text) => {
    if (!/^\\s*[[{]/.test(text)) return text;
    try { return parse(text, (_, v) => strict(v)); } catch (e) { if (e instanceof SyntaxError) return text; throw e; }
  };
  const show = (v) => typeof v === "string" ? v : v instanceof Error ? String(v) : stringify(v) ?? String(v);
  let left = maxChars;
  const print = (...parts) => {
    if (left <= 0) return;
    const line = apply(join, apply(map, parts, [show]), [" "]);
    log(line.length > left ? apply(slice, line, [0, left]) + " [output cut]" : line);
    left -= line.length + 1;
  };
  globalThis.console = { log: print, info: print, warn: print, error: print, debug: print };
  globalThis.tools = {
    call: async (name, args = {}) => read(await call(String(name), stringify(args))),
    list: () => parse(specs),
  };
  // QuickJS throws null when it has no memory left to make the error.
  const failed = (e) => ({ error: e === null ? "InternalError: out of memory" : cut(e instanceof Error ? e.name + ": " + e.message : "thrown: " + show(e)) });
  return (main) => apply(catch_, apply(then, main(), [(v) => ({ value: v === undefined ? "" : cut(show(v)) })]), [failed]);
}`;

if (!parentPort) throw new Error("script-worker runs only as a worker thread");
const port: MessagePort = parentPort;
const { code, specs, memoryBytes, outputChars, maxArgsChars } = workerData as SandboxData;
const post = (message: FromSandbox) => port.postMessage(message);
const clampHost = (text: string, limit: number): string => {
  const alreadyCut = new RegExp(`\\n\\[output cut at ${limit} of \\d+ characters\\]$`).exec(text);
  if (alreadyCut && alreadyCut.index <= limit) return text;
  return text.length > limit
    ? `${text.slice(0, limit)}\n[output cut at ${limit} of ${text.length} characters]`
    : text;
};
// Enforce output caps on the trusted host side too: VM prototype tampering must never bypass them.
const done = (result: { value?: string; error?: string }) =>
  post({
    type: "done",
    ...(result.value !== undefined ? { value: clampHost(result.value, outputChars) } : {}),
    ...(result.error !== undefined ? { error: clampHost(result.error, outputChars) } : {}),
  });

// Not at the top level: the desktop bundles this file as CommonJS.
async function main(): Promise<void> {
  const quickjs = await newQuickJSWASMModuleFromVariant(variant);
  const runtime = quickjs.newRuntime();
  runtime.setMemoryLimit(memoryBytes);
  runtime.setMaxStackSize(512 * 1024);
  // Nothing is ever disposed: the thread is ended with the VM in it, also after it ran out of memory.
  const vm = runtime.newContext();

  const pending = new Map<number, QuickJSDeferredPromise>();
  let calls = 0;
  let logCharsLeft = outputChars;
  const callFn = vm.newFunction("call", (name, args) => {
    const id = ++calls;
    const deferred = vm.newPromise();
    pending.set(id, deferred);
    const nameStr = vm.getString(name);
    const argsStr = vm.getString(args);
    // Reject oversized arguments before copying megabytes over postMessage into the parent thread.
    if (nameStr.length + argsStr.length > maxArgsChars) {
      post({ type: "call", id, name: "", args: "", oversized: true });
    } else {
      post({ type: "call", id, name: nameStr, args: argsStr });
    }
    return deferred.handle;
  });
  // Braces: the library reads whatever a host function returns as its result, and `postMessage` returns `true`.
  const logFn = vm.newFunction("log", (line) => {
    if (logCharsLeft <= 0) return;
    const raw = vm.getString(line);
    const alreadyCut = raw.endsWith(" [output cut]") && raw.length <= logCharsLeft + 13;
    const bounded =
      alreadyCut || raw.length <= logCharsLeft ? raw : `${raw.slice(0, logCharsLeft)} [output cut]`;
    logCharsLeft -= bounded.length + 1;
    post({ type: "log", line: bounded });
  });
  let outcome: ReturnType<typeof vm.newPromise>["handle"];

  /** Run what the VM can run now, then say whether it has finished. */
  function pump(): void {
    const jobs = runtime.executePendingJobs();
    if (jobs.error) {
      done({ error: describe(vm.dump(jobs.error)) });
      return;
    }
    const state = vm.getPromiseState(outcome);
    if (state.type === "rejected") done({ error: describe(vm.dump(state.error)) });
    else if (state.type === "fulfilled") {
      const dumped = vm.dump(state.value);
      const result: { value?: string; error?: string } =
        dumped && typeof dumped === "object"
          ? {
              ...(typeof (dumped as { value?: unknown }).value === "string"
                ? { value: (dumped as { value: string }).value }
                : {}),
              ...(typeof (dumped as { error?: unknown }).error === "string"
                ? { error: (dumped as { error: string }).error }
                : {}),
            }
          : { value: dumped === undefined ? "" : String(dumped) };
      // Calls the script did not wait for still run before it counts as finished.
      if (result.error !== undefined || pending.size === 0) done(result);
      else post({ type: "idle" });
    } else if (pending.size === 0) {
      done({ error: "The script waits for something that will never happen." });
    } else {
      post({ type: "idle" });
    }
  }

  /** An error the VM raised itself, such as a syntax error or running out of memory. */
  function describe(error: unknown): string {
    const { name, message } = (error ?? {}) as { name?: unknown; message?: unknown };
    return message === undefined ? String(error) : `${String(name)}: ${String(message)}`;
  }

  function start(): void {
    post({ type: "busy" });
    const boot = vm.unwrapResult(vm.evalCode(BOOT));
    const settings = [vm.newString(JSON.stringify(specs)), vm.newNumber(outputChars)];
    const run = vm.unwrapResult(vm.callFunction(boot, vm.undefined, ...settings, callFn, logFn));
    const main = vm.evalCode(`(async () => { ${code}\n})`, "script.js");
    if (main.error) {
      done({ error: describe(vm.dump(main.error)) });
      return;
    }
    const started = vm.callFunction(run, vm.undefined, main.value);
    if (started.error) {
      done({ error: describe(vm.dump(started.error)) });
      return;
    }
    outcome = started.value;
    pump();
  }

  port.on("message", ({ id, ok, text }: ToSandbox) => {
    const deferred = pending.get(id);
    if (!deferred) return;
    pending.delete(id);
    post({ type: "busy" });
    const value = ok ? vm.newString(text) : vm.newError(text);
    if (ok) deferred.resolve(value);
    else deferred.reject(value);
    value.dispose();
    pump();
  });

  start();
}

void main();
