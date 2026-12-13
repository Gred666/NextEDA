import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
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
import { ModelRouter } from "../src/models/router.js";
import type { AssistantMessage, ModelTurnInput } from "../src/models/types.js";
import { PolicyEngine } from "../src/policy.js";
import { AgentProfileRegistry, parseAgentProfileMarkdown } from "../src/profiles.js";

describe("Declarative Markdown AgentProfileRegistry (project > user > pack > builtin)", () => {
  it("parses frontmatter, preserves nested namespacing, and applies override precedence", () => {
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
        path.join(userDir, "reviewer.md"),
        [
          "---",
          "name: reviewer",
          "description: User global reviewer override.",
          "mode: subagent",
          "model: openai/gpt-5#high",
          "readOnly: true",
          "---",
          "User reviewer prompt.",
        ].join("\n"),
        "utf8",
      );

      writeFileSync(
        path.join(projectDir, "reviewer.md"),
        [
          "---",
          "name: reviewer",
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

      // Project override beats user override and builtin default.
      const reviewer = registry.get("reviewer");
      expect(reviewer?.source).toBe("project");
      expect(reviewer?.model).toBe("gemini/gemini-2.5-pro#high");
      expect(reviewer?.systemPrompt).toBe("Project reviewer prompt.");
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

      // Mutating tool was blocked inside the read-only subagent, while read-only tool ran.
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
});
