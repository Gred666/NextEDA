import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import {
  type AgentEvent,
  DELEGATE_SUBAGENT_TOOL_NAME,
  LeadEngineerAgent,
  runSubAgent,
} from "../src/agent.js";
import type { HostMcpGateway } from "../src/mcp-client.js";
import type { ModelTransport } from "../src/models/client.js";
import { ProviderRegistry } from "../src/models/registry.js";
import { ModelRouter, type RouteEvent } from "../src/models/router.js";
import type { AssistantMessage, ModelTurnInput } from "../src/models/types.js";
import { PolicyEngine } from "../src/policy.js";
import { AgentProfileRegistry, parseAgentProfileMarkdown } from "../src/profiles.js";
import { JsonlSessionStore } from "../src/session.js";

describe("Declarative Markdown AgentProfileRegistry (project > user > pack > builtin)", () => {
  // Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
  it("parses frontmatter, preserves nested namespacing, and applies override precedence", {
    timeout: 30_000,
  }, () => {
    const root = mkdtempSync(path.join(os.tmpdir(), "nexteda-profiles-"));
    try {
      const packDir = path.join(root, "pack-agents");
      const userDir = path.join(root, "user-agents");
      const projectDir = path.join(root, "project-agents");
      mkdirSync(path.join(packDir, "hardware"), { recursive: true });
      mkdirSync(userDir, { recursive: true });
      mkdirSync(projectDir, { recursive: true });

      writeFileSync(
        path.join(packDir, "hardware", "emc-checker.md"),
        [
          "---",
          "description: Check return paths and antenna keepout zones.",
          "mode: subagent",
          "model: deepseek/deepseek-reasoner#high",
          "readOnly: true",
          "tools:",
          "  - workspace_status",
          "  - pack_read",
          "maxTurns: 4",
          "---",
          "Inspect antenna keepout and ground return paths strictly from raw artifacts.",
        ].join("\n"),
        "utf8",
      );

      writeFileSync(
        path.join(userDir, "fab-reviewer.md"),
        [
          "---",
          "name: fab-reviewer",
          "description: The person's own fab reviewer.",
          "mode: subagent",
          "model: openai/gpt-5#high",
          "readOnly: true",
          "---",
          "User reviewer prompt.",
        ].join("\n"),
        "utf8",
      );

      writeFileSync(
        path.join(projectDir, "fab-reviewer.md"),
        [
          "---",
          "name: fab-reviewer",
          "description: Project-specific SHT40 fab reviewer.",
          "mode: subagent",
          "model: gemini/gemini-2.5-pro#high",
          "readOnly: true",
          "---",
          "Project reviewer prompt.",
        ].join("\n"),
        "utf8",
      );

      const registry = AgentProfileRegistry.discover({
        packDirs: [packDir],
        userDir,
        projectDir,
      });

      const emc = registry.get("hardware/emc-checker");
      expect(emc).toBeDefined();
      expect(emc?.source).toBe("pack");
      expect(emc?.model).toBe("deepseek/deepseek-reasoner#high");
      expect(emc?.tools).toEqual(["workspace_status", "pack_read"]);
      expect(emc?.maxTurns).toBe(4);
      expect(emc?.readOnly).toBe(true);

      // The project's role beats the person's own of the same name.
      const reviewer = registry.get("fab-reviewer");
      expect(reviewer?.source).toBe("project");
      expect(reviewer?.model).toBe("gemini/gemini-2.5-pro#high");
      expect(reviewer?.systemPrompt).toBe("Project reviewer prompt.");

      // Closing `---` at EOF without trailing newline must still parse frontmatter cleanly.
      const eofProfile = parseAgentProfileMarkdown(
        ["---", "name: eof-agent", "model: deepseek/deepseek-chat", "skills: [hw-checklist]", "---"].join(
          "\n",
        ),
        "fallback",
        "project",
      );
      expect(eofProfile.name).toBe("eof-agent");
      expect(eofProfile.model).toBe("deepseek/deepseek-chat");
      expect(eofProfile.skills).toEqual(["hw-checklist"]);
      expect(eofProfile.systemPrompt).toBe("");

      // Symlinked / junctioned profile roots or subdirectories must both be skipped.
      const outsideDir = mkdtempSync(path.join(os.tmpdir(), "nexteda-profiles-outside-"));
      try {
        writeFileSync(
          path.join(outsideDir, "escaped.md"),
          ["---", "name: escaped-agent", "mode: subagent", "---", "Should not load."].join("\n"),
          "utf8",
        );
        const linkSubdir = path.join(projectDir, "linked-outside");
        const linkedRoot = path.join(root, "linked-agents-root");
        if (process.platform === "win32") {
          execFileSync("cmd", ["/C", "mklink", "/J", linkSubdir, outsideDir], { stdio: "ignore" });
          execFileSync("cmd", ["/C", "mklink", "/J", linkedRoot, outsideDir], { stdio: "ignore" });
        } else {
          symlinkSync(outsideDir, linkSubdir);
          symlinkSync(outsideDir, linkedRoot);
        }
        const safeRegistry = AgentProfileRegistry.discover({ projectDir });
        expect(safeRegistry.get("escaped-agent")).toBeUndefined();

        const linkedRootRegistry = AgentProfileRegistry.discover({ projectDir: linkedRoot });
        expect(linkedRootRegistry.get("escaped-agent")).toBeUndefined();
      } finally {
        rmSync(outsideDir, { recursive: true, force: true });
      }
    } finally {
      rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("Dynamic subagent delegation, clean context, read-only isolation, and maxDepth", () => {
  it("delegates dynamically to a custom Markdown subagent with isolated context and read-only tools", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-delegate-"));
    try {
      const profiles = new AgentProfileRegistry();
      profiles.register(
        parseAgentProfileMarkdown(
          [
            "---",
            "name: datasheet-auditor",
            "description: Verify electrical ratings and pinout constraints directly against raw datasheet excerpts.",
            "mode: subagent",
            "model: gemini/gemini-2.5-pro#high",
            "readOnly: true",
            "tools: [workspace_status, pack_read]",
            "---",
            "Verify every rating against the provided text; mark missing specs unverified.",
          ].join("\n"),
          "datasheet-auditor",
          "project",
        ),
      );

      const hostCalls: string[] = [];
      const mockHost: HostMcpGateway = {
        async listTools() {
          return [
            {
              name: "workspace_status",
              description: "Inspect workspace status",
              input_schema: { type: "object", properties: {} },
            },
            {
              name: "pack_read",
              description: "Read pack file",
              input_schema: { type: "object", properties: {} },
            },
            {
              name: "workspace_create_workcopy",
              description: "Create workcopy (mutating)",
              input_schema: { type: "object", properties: {} },
            },
          ];
        },
        async callTool(name) {
          hostCalls.push(name);
          return { isError: false, text: `ok:${name}`, structuredContent: { ok: true } };
        },
        async listResources() {
          return [];
        },
        async readResource() {
          return "";
        },
        async close() {},
      };

      const seen: ModelTurnInput[] = [];
      const baseTransport: ModelTransport = {
        async complete(input: ModelTurnInput): Promise<AssistantMessage> {
          seen.push(input);
          if (seen.length === 1) {
            // Lead Engineer delegates to custom `datasheet-auditor` subagent.
            return {
              role: "assistant",
              origin: "anthropic",
              blocks: [
                {
                  type: "tool_call",
                  id: "del_1",
                  name: DELEGATE_SUBAGENT_TOOL_NAME,
                  arguments: {
                    agent: "datasheet-auditor",
                    brief: "Check SHT40 VDD range and pull-up resistor minimum.",
                    artifacts: [{ path: "sht40.txt", content: "VDD 1.08..3.6V; Rp >= 390 ohm at 3.3V" }],
                  },
                },
              ],
            };
          }
          if (seen.length === 2) {
            // Subagent tries an allowed read-only tool AND a disallowed mutating tool.
            return {
              role: "assistant",
              origin: "gemini",
              blocks: [
                { type: "tool_call", id: "sub_1", name: "workspace_status", arguments: {} },
                { type: "tool_call", id: "sub_2", name: "workspace_create_workcopy", arguments: {} },
              ],
            };
          }
          if (seen.length === 3) {
            return {
              role: "assistant",
              origin: "gemini",
              blocks: [{ type: "text", text: "[datasheet] SHT40 VDD 1.08-3.6V, Rp>=390 ohm." }],
            };
          }
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [{ type: "text", text: "Subagent confirmed SHT40 ratings." }],
          };
        },
      };

      const router = new ModelRouter({
        registry: new ProviderRegistry(),
        transport: baseTransport,
        routing: { default: { provider: "anthropic", model: "claude-sonnet" } },
      });

      const events: AgentEvent[] = [];
      const lead = new LeadEngineerAgent({
        projectRoot: dir,
        target: { provider: "anthropic", model: "claude-sonnet", effort: "medium" },
        transport: baseTransport,
        router,
        policy: new PolicyEngine(),
        host: mockHost,
        profiles,
        onEvent: (e) => events.push(e),
      });

      const finalReply = await lead.runTurn("PRIVATE_LEAD_SECRET: Please audit SHT40 ratings.");
      expect(finalReply.blocks[0]).toEqual({
        type: "text",
        text: "Subagent confirmed SHT40 ratings.",
      });

      // Lead prompt advertised the custom subagent catalog.
      expect(seen[0]?.system).toContain("datasheet-auditor");

      // Subagent turn 1 ran on `gemini/gemini-2.5-pro#high` with ZERO Lead Engineer history!
      const subagentTurn = seen[1];
      expect(subagentTurn?.target.provider).toBe("gemini");
      expect(subagentTurn?.target.model).toBe("gemini-2.5-pro");
      expect(subagentTurn?.target.effort).toBe("high");
      expect(subagentTurn?.history).toHaveLength(1);
      expect(JSON.stringify(subagentTurn?.history)).not.toContain("PRIVATE_LEAD_SECRET");
      expect(subagentTurn?.tools.map((t) => t.name)).toEqual(["workspace_status", "pack_read"]);

      // Mutating tool was blocked inside the read-only subagent, while read-only tool ran. A profile without
      // `review: true` leaves nothing behind for the review gate (#437).
      expect(hostCalls).toEqual(["workspace_status"]);
      expect(
        events.some(
          (e) =>
            e.type === "tool_blocked" &&
            e.role === "datasheet-auditor" &&
            e.name === "workspace_create_workcopy",
        ),
      ).toBe(true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("enforces maxDepth to prevent recursive subagent spawning", async () => {
    const profile = new AgentProfileRegistry().get("reviewer");
    if (!profile) throw new Error("missing reviewer");
    const noopTransport: ModelTransport = {
      async complete() {
        return { role: "assistant", origin: "gemini", blocks: [{ type: "text", text: "ok" }] };
      },
    };
    await expect(
      runSubAgent({
        profile,
        brief: "nested attempt",
        target: { provider: "gemini", model: "gemini-2.5-pro", effort: "medium" },
        transport: noopTransport,
        depth: 2,
        maxDepth: 1,
      }),
    ).rejects.toThrow(/exceeds maxDepth/);
  });

  it("isolates credentials across delegated providers, routes Lead via ModelRouter, enforces Lead disallowedTools, and loads profile skills", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-sec-delegate-"));
    try {
      const profiles = new AgentProfileRegistry();
      profiles.register(
        parseAgentProfileMarkdown(
          [
            "---",
            "name: datasheet-auditor",
            "description: Read-only datasheet checker.",
            "mode: subagent",
            "model: gemini/gemini-2.5-pro#high",
            "readOnly: true",
            "skills: [sht40-limits]",
            "---",
            "Audit ratings.",
          ].join("\n"),
          "datasheet-auditor",
          "project",
        ),
      );
      const customLead = parseAgentProfileMarkdown(
        [
          "---",
          "name: lead",
          "mode: primary",
          "readOnly: false",
          "disallowedTools: [workspace_create_workcopy]",
          "skills: [lead-discipline]",
          "---",
          "Lead hardware engineer.",
        ].join("\n"),
        "lead",
        "project",
      );

      const hostCalls: string[] = [];
      const mockHost: HostMcpGateway = {
        async listTools() {
          return [
            {
              name: "workspace_status",
              description: "Status",
              input_schema: { type: "object", properties: {} },
              annotations: { readOnlyHint: true },
            },
            {
              name: "workspace_create_workcopy",
              description: "Create workcopy",
              input_schema: { type: "object", properties: {} },
              annotations: { readOnlyHint: false },
            },
          ];
        },
        async callTool(name) {
          hostCalls.push(name);
          return { isError: false, text: "ok" };
        },
        async listResources() {
          return [];
        },
        async readResource() {
          return "";
        },
        async close() {},
      };

      const seen: ModelTurnInput[] = [];
      const routeEvents: RouteEvent[] = [];
      let leadAttempts = 0;

      const baseTransport: ModelTransport = {
        async complete(input: ModelTurnInput): Promise<AssistantMessage> {
          seen.push(input);
          // First Lead attempt fails with 429 on anthropic -> router must fail over to qwen!
          if (input.target.provider === "anthropic" && leadAttempts === 0) {
            leadAttempts++;
            throw Object.assign(new Error("429 anthropic rate limit"), { status: 429 });
          }
          if (input.target.provider === "qwen" && seen.length === 2) {
            // Lead attempts both a disallowed tool AND delegation to Gemini subagent.
            return {
              role: "assistant",
              origin: "qwen",
              blocks: [
                { type: "tool_call", id: "bad_1", name: "workspace_create_workcopy", arguments: {} },
                {
                  type: "tool_call",
                  id: "del_1",
                  name: DELEGATE_SUBAGENT_TOOL_NAME,
                  arguments: { agent: "datasheet-auditor", brief: "Check VDD" },
                },
              ],
            };
          }
          if (input.target.provider === "gemini") {
            return {
              role: "assistant",
              origin: "gemini",
              blocks: [{ type: "text", text: "Gemini audited VDD cleanly." }],
            };
          }
          return {
            role: "assistant",
            origin: input.target.provider,
            blocks: [{ type: "text", text: "Done." }],
          };
        },
      };

      const registry = new ProviderRegistry([
        {
          id: "qwen",
          name: "Qwen",
          wireApi: "openai-chat-completions",
          baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
          apiKeys: ["QWEN_OWN_KEY"],
        },
        {
          id: "gemini",
          name: "Gemini",
          wireApi: "gemini-generate-content",
          apiKeys: ["GEMINI_OWN_KEY"],
        },
      ]);
      const router = new ModelRouter({
        registry,
        transport: baseTransport,
        routing: {
          default: { provider: "anthropic", model: "claude-sonnet" },
          fallbacks: [{ provider: "qwen", model: "qwen3-max" }],
        },
        onRouteEvent: (e) => routeEvents.push(e),
      });

      const events: AgentEvent[] = [];
      const lead = new LeadEngineerAgent({
        projectRoot: dir,
        target: {
          provider: "anthropic",
          model: "claude-sonnet",
          effort: "medium",
          apiKey: "ANTHROPIC_PRIVATE_SECRET",
          baseUrl: "https://anthropic-proxy.internal",
          headers: { "X-Ant-Secret": "1" },
        },
        transport: baseTransport,
        router,
        profile: customLead,
        profiles,
        host: mockHost,
        policy: new PolicyEngine(),
        resolveSkill: async (ref) => `## Loaded Skill: ${ref}`,
        onEvent: (e) => events.push(e),
      });

      const reply = await lead.runTurn("Audit board");
      expect(reply.blocks[0]).toEqual({ type: "text", text: "Done." });

      // 1. Lead routed through ModelRouter (429 on anthropic -> fallback to qwen without leaking Anthropic key).
      expect(routeEvents.some((e) => e.type === "route_attempt" && e.role === "lead")).toBe(true);
      expect(routeEvents.some((e) => e.type === "route_fallback" && e.toProvider === "qwen")).toBe(true);
      const qwenTurn = seen.find((t) => t.target.provider === "qwen");
      expect(qwenTurn?.target.apiKey).toBe("QWEN_OWN_KEY");
      expect(qwenTurn?.system).toContain("## Loaded Skill: lead-discipline");

      // 2. Delegated Gemini subagent NEVER received Anthropic's apiKey/baseUrl/headers, got its own role name & skill!
      const geminiTurn = seen.find((t) => t.target.provider === "gemini");
      expect(geminiTurn).toBeDefined();
      expect(geminiTurn?.target.apiKey).toBe("GEMINI_OWN_KEY");
      expect(geminiTurn?.target.baseUrl).toBeUndefined();
      expect(geminiTurn?.target.headers?.["X-Ant-Secret"]).toBeUndefined();
      expect(geminiTurn?.system).toContain("## Loaded Skill: sht40-limits");
      expect(routeEvents.some((e) => e.type === "route_attempt" && e.role === "datasheet-auditor")).toBe(
        true,
      );

      // 3. Lead disallowedTools enforced at execution time too (never invoked host tool).
      expect(hostCalls).not.toContain("workspace_create_workcopy");
      expect(
        events.some(
          (e) => e.type === "tool_blocked" && e.role === "lead" && e.name === "workspace_create_workcopy",
        ),
      ).toBe(true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("Agent profile frontmatter follows YAML semantics", () => {
  it("keeps readOnly true when the line carries a YAML comment and reads block scalars", () => {
    // A misread readOnly hands shell and mutating host tools to a subagent its author meant read-only.
    const commented = parseAgentProfileMarkdown(
      "---\nname: bom-check\nmode: subagent\nreadOnly: true # must never write\n---\nCheck the BOM.",
      "bom-check",
      "project",
    );
    expect(commented.readOnly).toBe(true);

    const folded = parseAgentProfileMarkdown(
      "---\nname: datasheet\ndescription: >\n  Use when: a part number needs\n  its datasheet limits checked\nmode: subagent\ntools:\n  - pack_read\n---\nRead datasheets.",
      "datasheet",
      "project",
    );
    expect(folded.description).toBe("Use when: a part number needs its datasheet limits checked");
    expect(folded.tools).toEqual(["pack_read"]);
    expect(folded.systemPrompt).toBe("Read datasheets.");
  });
});

describe("Agent profile readOnly must be unambiguous", () => {
  it("rejects a readOnly value that is neither true nor false instead of granting write access", () => {
    // YAML 1.2 reads `yes` / `on` as strings; treating them as false would hand a meant-read-only
    // subagent the local shell and mutating host tools.
    for (const value of ["yes", "on", "1", "readonly"]) {
      expect(() =>
        parseAgentProfileMarkdown(
          `---\nname: x\nmode: subagent\nreadOnly: ${value}\n---\nBody`,
          "x",
          "project",
        ),
      ).toThrow(/readOnly/);
    }
    expect(
      parseAgentProfileMarkdown('---\nmode: subagent\nread_only: "False"\n---\nB', "y", "project").readOnly,
    ).toBe(false);
  });
});

describe("Subagent token usage", () => {
  it("adds delegated subagent usage to the lead total and the persisted session", async () => {
    // A reviewer on a second vendor costs real tokens; leaving them out under-reports the session's cost.
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-sub-usage-"));
    try {
      const profiles = new AgentProfileRegistry();
      let call = 0;
      const transport: ModelTransport = {
        async complete(): Promise<AssistantMessage> {
          call++;
          if (call === 1) {
            return {
              role: "assistant",
              origin: "anthropic",
              usage: { inputTokens: 100, outputTokens: 10 },
              blocks: [
                {
                  type: "tool_call",
                  id: "d1",
                  name: DELEGATE_SUBAGENT_TOOL_NAME,
                  arguments: { agent: "reviewer", brief: "Review the BOM." },
                },
              ],
            };
          }
          if (call === 2) {
            return {
              role: "assistant",
              origin: "anthropic",
              usage: { inputTokens: 40, outputTokens: 4 },
              blocks: [{ type: "text", text: "BOM ok." }],
            };
          }
          return {
            role: "assistant",
            origin: "anthropic",
            usage: { inputTokens: 200, outputTokens: 20 },
            blocks: [{ type: "text", text: "Done." }],
          };
        },
      };
      const store = new JsonlSessionStore(dir, "s1");
      const lead = new LeadEngineerAgent({
        projectRoot: dir,
        target: { provider: "anthropic", model: "claude-sonnet", effort: "medium" },
        transport,
        policy: new PolicyEngine(),
        profiles,
        sessionStore: store,
      });
      await lead.runTurn("Check the BOM.");
      const expected = { inputTokens: 340, outputTokens: 34 };
      expect(lead.getTotalUsage()).toEqual(expected);
      expect(new JsonlSessionStore(dir, "s1").load().totalUsage).toEqual(expected);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
