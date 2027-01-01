// The tools the runtime offers itself, and which tools a role gets to see.
import type { HostMcpGateway } from "./mcp-client.js";
import type { ToolSpec } from "./models/types.js";
import type { PolicyEngine } from "./policy.js";
import type { AgentProfile } from "./profiles.js";
import { OPEN_IMAGE_TOOL_NAME } from "./run-images.js";
import { READ_RUN_FILE_TOOL_NAME } from "./run-text.js";
import { SEARCH_TOOLS_TOOL_NAME } from "./tool-disclosure.js";
import { READ_TOOL_OUTPUT_TOOL_NAME } from "./tool-output.js";
import { NOT_CALLABLE_FROM_SCRIPT, TOOL_SCRIPT_TOOL_NAME } from "./tool-script.js";

export const LOCAL_EXEC_TOOL_NAME = "exec_project_command";

export const DELEGATE_SUBAGENT_TOOL_NAME = "delegate_subagent";

export const LOCAL_EXEC_TOOL_SPEC: ToolSpec = {
  name: LOCAL_EXEC_TOOL_NAME,
  description:
    "Execute a local analysis or verification command inside the current project directory. Commands with real-world side effects require user confirmation; disabled in untrusted/readonly mode.",
  input_schema: {
    type: "object",
    required: ["command"],
    properties: {
      command: { type: "string" },
      cwd: { type: "string" },
      timeoutMs: { type: "number" },
    },
    additionalProperties: false,
  },
};

/** Paths one delegation may name for the subagent to read itself. */
export const MAX_ARTIFACT_PATHS = 20;

export const DELEGATE_SUBAGENT_TOOL_SPEC: ToolSpec = {
  name: DELEGATE_SUBAGENT_TOOL_NAME,
  description: [
    "Delegate a bounded, self-contained task to a clean-context subagent defined in the profile registry. Provide all needed paths, constraints, and expected output format in `brief`; only the subagent's final summary returns.",
    "Delegate only when it clearly pays: (1) independent read-only checks that can run side by side, such as several datasheets or pages to compare; (2) reading a large, noisy source (over about 24 KB) whose detail would crowd your context; (3) an independent hunt for counterexamples before releasing, changing a board or anything irreversible.",
    "Do not delegate a simple step you can do yourself in one or two tool calls, or a chain of edits that depend on each other: each delegation costs a full extra context.",
    "Name project files in `artifactPaths` (relative paths) and the subagent reads them itself; `artifacts` is only for short inline snippets (16 KiB in all).",
    "`diversity`: `cross_vendor` runs the subagent on a model family other than yours, `panel` on two different families side by side for independent findings; both fall back honestly when only one family is configured. `model` picks one of the configured models by name.",
  ].join(" "),
  input_schema: {
    type: "object",
    required: ["agent", "brief"],
    properties: {
      agent: { type: "string" },
      brief: { type: "string" },
      diversity: { type: "string", enum: ["same", "cross_vendor", "panel"] },
      model: { type: "string" },
      artifactPaths: { type: "array", items: { type: "string" }, maxItems: MAX_ARTIFACT_PATHS },
      artifacts: {
        type: "array",
        items: {
          type: "object",
          required: ["path", "content"],
          properties: {
            path: { type: "string" },
            content: { type: "string" },
          },
          additionalProperties: false,
        },
      },
    },
    additionalProperties: false,
  },
};

export function knownToolNames(hostTools: readonly ToolSpec[]): Set<string> {
  return new Set([
    ...hostTools.map((tool) => tool.name),
    LOCAL_EXEC_TOOL_NAME,
    DELEGATE_SUBAGENT_TOOL_NAME,
    READ_TOOL_OUTPUT_TOOL_NAME,
    OPEN_IMAGE_TOOL_NAME,
    READ_RUN_FILE_TOOL_NAME,
    TOOL_SCRIPT_TOOL_NAME,
    SEARCH_TOOLS_TOOL_NAME,
  ]);
}

/**
 * For a script's calls: a tool that only reads and asks nobody may run beside others like it. One that
 * would show a card runs alone, so cards come one at a time.
 */
export function runsWithoutAsking(
  spec: ToolSpec | undefined,
  policy: PolicyEngine,
  host?: HostMcpGateway,
): boolean {
  return (
    spec?.annotations?.readOnlyHint === true &&
    !host?.hostConfirmsCall?.(spec.name) &&
    policy.evaluateToolCall(spec.name, spec.annotations).allowed
  );
}

/** A script is offered only when there is something it can call. */
export function withUsableScript(tools: ToolSpec[]): ToolSpec[] {
  return tools.some((t) => !NOT_CALLABLE_FROM_SCRIPT.has(t.name))
    ? tools
    : tools.filter((t) => t.name !== TOOL_SCRIPT_TOOL_NAME);
}

export function filterToolsForProfile(tools: ToolSpec[], profile: AgentProfile): ToolSpec[] {
  const allow = profile.tools && profile.tools.length > 0 ? new Set(profile.tools) : null;
  const deny = profile.disallowedTools ? new Set(profile.disallowedTools) : null;
  return tools.filter((tool) => {
    if (allow && !allow.has(tool.name)) return false;
    if (deny?.has(tool.name)) return false;
    return true;
  });
}
