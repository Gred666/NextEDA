// One tool call from the model: who runs it, and what goes back.
import { randomUUID } from "node:crypto";
import type { AgentEvent, ToolEventCall } from "./agent-events.js";
import { type CommandGuard, execProjectCommand } from "./exec.js";
import { decodedImageBytes, MAX_TOOL_IMAGE_BYTES } from "./images.js";
import type { HostImage, HostMcpGateway } from "./mcp-client.js";
import type { ImageBlock, TextBlock, ToolCallBlock, ToolResultBlock, ToolSpec } from "./models/types.js";
import { LOCAL_EXEC_TOOL_NAME } from "./own-tools.js";
import { oneLine } from "./pack-catalog.js";
import type { PolicyEngine } from "./policy.js";
import type { Redactor } from "./redact.js";
import { LinkedRunFiles, OPEN_IMAGE_TOOL_NAME, openImage } from "./run-images.js";
import { READ_RUN_FILE_TOOL_NAME, readRunFile } from "./run-text.js";
import { READ_TOOL_OUTPUT_TOOL_NAME, type ToolOutputGate } from "./tool-output.js";
import { type InScript, TOOL_SCRIPT_TOOL_NAME } from "./tool-script.js";

const MAX_TOOL_TITLE_CHARS = 40;

/** A spilled read result over this many bytes gets a line pointing at a read-only subagent (#238). */
const LARGE_PAYLOAD_HINT_BYTES = 24 * 1024;

/**
 * The host owns the handover baton, so an attached host must positively report `host_controlled`
 * before local scripts run. Any failure leaves the baton unknown and blocks (fail closed): a status
 * error can be exactly the moment the user's EDA holds the project files open.
 */
async function checkHostAllowsLocalExec(host?: HostMcpGateway): Promise<string | null> {
  if (!host) return null;
  let payload: Record<string, unknown> | undefined;
  try {
    const status = await host.callTool("workspace_status", {});
    if (status.isError) {
      return `Local command execution blocked: host could not report the workspace baton (${status.text.slice(0, 300)}).`;
    }
    payload = status.structuredContent ?? tryParseJsonRecord(status.text);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    return `Local command execution blocked: host workspace_status failed (${message}).`;
  }
  const mode = payload?.mode;
  const handoverMode = payload?.handoverMode;
  if (mode === "readonly" || handoverMode === "readonly") {
    return "Local command execution blocked: host workspace is open in readonly mode; use workspace_list_files / workspace_read_file instead.";
  }
  if (handoverMode === "user_editing") {
    return "Local command execution blocked: workspace handover baton is held by the user (user_editing); reclaim control before running scripts.";
  }
  if (handoverMode !== "host_controlled") {
    return `Local command execution blocked: host did not report a known workspace baton (handoverMode=${JSON.stringify(handoverMode)}).`;
  }
  return null;
}

export function tryParseJsonRecord(text: string): Record<string, unknown> | undefined {
  const trimmed = text.trim();
  if (!trimmed.startsWith("{")) return undefined;
  try {
    const parsed = JSON.parse(trimmed) as unknown;
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : undefined;
  } catch {
    return undefined;
  }
}

/** What a tool calls itself, on one line; empty if it has no title. */
export const toolTitle = (spec: ToolSpec | undefined): string =>
  oneLine(spec?.annotations?.title ?? "", MAX_TOOL_TITLE_CHARS);

/**
 * Run one call between its `tool_called` and its `tool_ended`, so every call announced is ended once, however
 * it ends. What the events quote has its keys hidden, as the history does.
 */
export async function announceCall(
  role: string,
  call: ToolCallBlock,
  redactor: Redactor,
  onEvent: ((event: AgentEvent) => void) | undefined,
  run: (of: ToolEventCall, onEvent: (event: AgentEvent) => void) => Promise<ToolResultBlock>,
  spec: ToolSpec | undefined,
  script?: InScript,
): Promise<ToolResultBlock> {
  const of: ToolEventCall = {
    role,
    callId: randomUUID(),
    name: call.name,
    ...(script ? { parentCallId: script.parentCallId } : {}),
  };
  const emit = (event: AgentEvent) => {
    if (event.type === "tool_blocked") script?.blocked();
    onEvent?.(event.type === "tool_blocked" ? { ...event, reason: redactor.text(event.reason) } : event);
  };
  const args = redactor.args(call.arguments);
  const title = toolTitle(spec);
  emit({ type: "tool_called", ...of, args, ...(title ? { title } : {}) });
  const started = performance.now();
  const ended = (result: ToolResultBlock) => {
    const text = result.blocks.flatMap((b) => (b.type === "text" ? [redactor.text(b.text)] : [])).join("\n");
    const durationMs = Math.round(performance.now() - started);
    emit({ type: "tool_ended", ...of, isError: result.is_error === true, durationMs, text });
  };
  let result: ToolResultBlock;
  try {
    result = await run(of, emit);
  } catch (err) {
    // The caller puts this same text into the history.
    const message = err instanceof Error ? err.message : String(err);
    ended(errorToolResult(call, `Tool execution error: ${message}`));
    throw err;
  }
  ended(result);
  return result;
}

export async function dispatchToolCall(options: {
  of: ToolEventCall;
  call: ToolCallBlock;
  toolSpec?: ToolSpec;
  projectRoot?: string;
  commandGuard?: CommandGuard | "none";
  policy: PolicyEngine;
  host?: HostMcpGateway;
  toolOutput?: ToolOutputGate;
  canReadBackOutput?: boolean;
  /** The caller can delegate: a large spilled result then says a read-only subagent could read it instead. */
  delegateHint?: boolean;
  linkedFiles?: LinkedRunFiles;
  canOpenImages?: boolean;
  canReadRunFiles?: boolean;
  redactor: Redactor;
  signal?: AbortSignal;
  onEvent?: (event: AgentEvent) => void;
  /** Set for a call made from a script, when the script has ended by itself. */
  withdrawn?: AbortSignal;
  /** Runs `call` when it is `run_tool_script`. */
  script: () => Promise<{ text: string; isError: boolean }>;
}): Promise<ToolResultBlock> {
  const { of, call, toolSpec, projectRoot, policy, host, toolOutput, signal, onEvent } = options;

  // Oversized results leave the conversation here, so history, JSONL and the cached prefix stay small.
  // Keys are hidden first, so the file on disk is clean as well.
  const gateText = (raw: string): string => {
    const text = options.redactor.text(raw);
    if (!toolOutput) return text;
    const gated = toolOutput.apply(call, text, options.canReadBackOutput === true);
    if (gated.spilled) {
      onEvent?.({ type: "tool_output_spilled", ...of, ...gated.spilled });
      if (options.delegateHint && gated.spilled.bytes > LARGE_PAYLOAD_HINT_BYTES) {
        return `${gated.text}\nTo dig through all of it without filling your context, delegate a read-only subagent with the question and this id.`;
      }
    }
    return gated.text;
  };

  if (call.name === TOOL_SCRIPT_TOOL_NAME) {
    const ran = await options.script();
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: ran.isError,
      blocks: [{ type: "text", text: gateText(ran.text) }],
    };
  }

  if (call.name === READ_TOOL_OUTPUT_TOOL_NAME) {
    if (!toolOutput) {
      return errorToolResult(call, "Tool output storage is not enabled for this agent.");
    }
    const read = toolOutput.read(call.arguments);
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: read.isError,
      blocks: [{ type: "text", text: read.text }],
    };
  }

  if (call.name === OPEN_IMAGE_TOOL_NAME) {
    const opened = await openImage(call.arguments, options.linkedFiles ?? new LinkedRunFiles(), host);
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: opened.isError,
      blocks: opened.blocks,
    };
  }

  if (call.name === READ_RUN_FILE_TOOL_NAME) {
    const read = await readRunFile(
      call.arguments,
      options.linkedFiles ?? new LinkedRunFiles(),
      host,
      options.redactor.text,
    );
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: read.isError,
      blocks: [{ type: "text", text: read.text }],
    };
  }

  if (call.name === LOCAL_EXEC_TOOL_NAME) {
    if (!projectRoot) {
      return errorToolResult(call, "No projectRoot configured for local command execution.");
    }
    const hostBlockReason = await checkHostAllowsLocalExec(host);
    if (hostBlockReason) {
      onEvent?.({
        type: "tool_blocked",
        ...of,
        category: "destructive_file_op",
        reason: hostBlockReason,
      });
      return errorToolResult(call, hostBlockReason);
    }
    const command = String(call.arguments.command ?? "");
    const cwd = typeof call.arguments.cwd === "string" ? call.arguments.cwd : undefined;
    const timeoutMs = typeof call.arguments.timeoutMs === "number" ? call.arguments.timeoutMs : undefined;
    const result = await execProjectCommand(policy, {
      projectRoot,
      guard: options.commandGuard,
      command,
      cwd,
      timeoutMs,
      signal,
      withdrawn: options.withdrawn,
    });
    if (!result.executed) {
      const reason = result.blockedReason ?? "Command blocked";
      onEvent?.({
        type: "tool_blocked",
        ...of,
        category: result.blockedCategory,
        reason,
      });
      return {
        type: "tool_result",
        call_id: call.id,
        name: call.name,
        is_error: true,
        blocks: [{ type: "text", text: JSON.stringify(result) }],
      };
    }
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: result.exitCode !== 0 || result.timedOut || result.aborted === true,
      blocks: [{ type: "text", text: gateText(JSON.stringify(result)) }],
    };
  }

  if (!host) {
    return errorToolResult(call, `No MCP host attached for tool ${call.name}`);
  }

  if (signal?.aborted || options.withdrawn?.aborted) {
    const reason = "Cancelled before it ran.";
    onEvent?.({ type: "tool_blocked", ...of, reason });
    return errorToolResult(call, reason);
  }

  const hostConfirms = host.hostConfirmsCall?.(call.name) === true;
  const auth = await policy.authorizeToolCall(
    call.name,
    // The decision card must show what is being approved, not only which tool.
    `Invoke host MCP tool "${call.name}" with arguments ${JSON.stringify(call.arguments)}`,
    undefined,
    toolSpec?.annotations,
    hostConfirms,
    options.withdrawn,
  );
  if (!auth.approved) {
    const reason = auth.reason ?? "Tool call blocked";
    onEvent?.({
      type: "tool_blocked",
      ...of,
      category: auth.category,
      reason,
    });
    return errorToolResult(call, reason);
  }

  // The card may have been answered after the call was abandoned: then nothing is to run.
  if (signal?.aborted || options.withdrawn?.aborted) {
    const reason = "Cancelled before it ran.";
    onEvent?.({ type: "tool_blocked", ...of, reason });
    return errorToolResult(call, reason);
  }

  // The signal reaches the host as notifications/cancelled, so an abandoned call is not written.
  // When the host itself asks for confirmation, withdraw its elicitation card too if the script ended.
  const callSignal =
    hostConfirms && options.withdrawn
      ? signal
        ? AbortSignal.any([signal, options.withdrawn])
        : options.withdrawn
      : signal;
  const res = await host.callTool(call.name, call.arguments, { signal: callSignal });
  // The links stay out of the gate: they are short, and the model needs them to open a picture.
  const linked =
    options.linkedFiles?.add(
      res.resourceLinks,
      { openImages: options.canOpenImages === true, readFiles: options.canReadRunFiles === true },
      call.name,
    ) ?? "";
  return {
    type: "tool_result",
    call_id: call.id,
    name: call.name,
    is_error: res.isError,
    blocks: [
      {
        type: "text",
        text: gateText(res.structuredContent ? JSON.stringify(res.structuredContent) : res.text),
      },
      ...(linked ? [{ type: "text" as const, text: linked }] : []),
      ...(res.images ?? []).map(toolImageBlock),
    ],
  };
}

/** An image the host returned, or a note in its place when it is too large to send to any vendor. */
function toolImageBlock(image: HostImage): ImageBlock | TextBlock {
  const block: ImageBlock = { type: "image", media_type: image.mimeType, data: image.data };
  const bytes = decodedImageBytes(block);
  if (bytes <= MAX_TOOL_IMAGE_BYTES) return block;
  const mib = (n: number) => (n / 1024 / 1024).toFixed(1);
  return {
    type: "text",
    text: `[image not attached: ${image.mimeType}, ${mib(bytes)} MiB is over the ${mib(MAX_TOOL_IMAGE_BYTES)} MiB limit]`,
  };
}

export function buildStepFailureSignature(
  calls: readonly ToolCallBlock[],
  results: readonly ToolResultBlock[],
): string | null {
  const byId = new Map(results.map((r) => [r.call_id, r]));
  let hasError = false;
  const stepParts: string[] = [];
  for (const call of calls) {
    const isErr = byId.get(call.id)?.is_error === true;
    if (isErr) hasError = true;
    // Include all calls (succeeded + failed) so steps making forward progress on other tools never false-trip.
    stepParts.push(`${isErr ? "E" : "O"}:${call.name}:${stableJson(call.arguments)}`);
  }
  return hasError ? stepParts.sort().join("|") : null;
}

function stableJson(value: unknown): string {
  if (value === null || typeof value !== "object") {
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return `[${value.map((item) => (item === undefined ? "null" : stableJson(item))).join(",")}]`;
  }
  const rec = value as Record<string, unknown>;
  const keys = Object.keys(rec)
    .filter((k) => rec[k] !== undefined)
    .sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${stableJson(rec[k])}`).join(",")}}`;
}

export function errorToolResult(call: ToolCallBlock, text: string): ToolResultBlock {
  return {
    type: "tool_result",
    call_id: call.id,
    name: call.name,
    is_error: true,
    blocks: [{ type: "text", text }],
  };
}

/** What the model is told about a call the app closed on before it returned. Nothing is run again. */
export function interruptedResult(call: ToolCallBlock): ToolResultBlock {
  const command =
    call.name === LOCAL_EXEC_TOOL_NAME
      ? " The command may still have been running and may have been cut off part way."
      : call.name === TOOL_SCRIPT_TOOL_NAME
        ? " Some of the script's calls may have run."
        : "";
  return errorToolResult(
    call,
    `The application closed before this call returned. What it did is not known: check before doing it again.${command}`,
  );
}

/**
 * Run one step's tool calls in their order, except that consecutive calls `parallel` accepts run together,
 * at most `limit` at a time (#238). Results keep the calls' order. `run` must not throw.
 */
export async function runToolStep(
  calls: readonly ToolCallBlock[],
  options: {
    parallel: (call: ToolCallBlock) => boolean;
    run: (call: ToolCallBlock) => Promise<ToolResultBlock>;
    limit: number;
  },
): Promise<ToolResultBlock[]> {
  const results: ToolResultBlock[] = new Array(calls.length);
  let i = 0;
  while (i < calls.length) {
    let end = i;
    while (end < calls.length && options.parallel(calls[end] as ToolCallBlock)) end++;
    if (end - i > 1) {
      let next = i;
      const worker = async () => {
        while (next < end) {
          const k = next++;
          results[k] = await options.run(calls[k] as ToolCallBlock);
        }
      };
      await Promise.all(Array.from({ length: Math.min(options.limit, end - i) }, worker));
      i = end;
    } else {
      results[i] = await options.run(calls[i] as ToolCallBlock);
      i++;
    }
  }
  return results;
}
