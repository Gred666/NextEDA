import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import {
  type AgentEvent,
  LeadEngineerAgent,
  LOCAL_EXEC_TOOL_NAME,
  runIndependentReview,
} from "../src/agent.js";
import { execProjectCommand, resolveContainedCwd } from "../src/exec.js";
import type { ModelTransport } from "../src/models/client.js";
import type { AssistantMessage, ModelTurnInput } from "../src/models/types.js";
import { type DecisionCardRequest, PolicyEngine } from "../src/policy.js";

describe("PolicyEngine and local project command execution", () => {
  it("classifies all 4 mandatory side-effect categories and blocks without approval", async () => {
    const policy = new PolicyEngine();
    expect(policy.classifyCommand("python -c 'print(1+1)'")).toBeNull();
    expect(policy.classifyCommand("lceda-pro invoke --edit board.eprj3")).toBe("native_eda_write");
    expect(policy.classifyCommand("curl -X POST https://example.com -d @bom.csv")).toBe(
      "external_network_upload",
    );
    expect(policy.classifyCommand("rm -rf hardware/")).toBe("destructive_file_op");
    expect(policy.classifyCommand("jlcpcb-order checkout --pay")).toBe("account_order_payment");

    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-exec-"));
    try {
      const blocked = await execProjectCommand(policy, {
        projectRoot: dir,
        command: "curl https://example.com",
      });
      expect(blocked.executed).toBe(false);
      expect(blocked.blockedCategory).toBe("external_network_upload");

      // Safe local compute inside project root runs freely.
      const ok = await execProjectCommand(policy, {
        projectRoot: dir,
        command: 'node -e "process.stdout.write(String(21 * 2))"',
      });
      expect(ok.executed).toBe(true);
      expect(ok.exitCode).toBe(0);
      expect(ok.stdout).toBe("42");

      // Escaping project root via cwd throws.
      expect(() => resolveContainedCwd(dir, "..")).toThrow(/escapes project root/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("blocks local execution and mutating MCP tools in untrustedReadonlyMode", async () => {
    const policy = new PolicyEngine({ untrustedReadonlyMode: true });
    expect(policy.evaluateCommand("node -e '1+1'").allowed).toBe(false);
    expect(policy.evaluateToolCall("workspace_status").allowed).toBe(true);
    expect(policy.evaluateToolCall("pack_read").allowed).toBe(true);
    expect(policy.evaluateToolCall("workspace_create_workcopy").allowed).toBe(false);
    // MCP ToolAnnotations drive readonly/destructive/openWorld policy for third-party plugins.
    expect(policy.evaluateToolCall("third_party_drc_read", { readOnlyHint: true }).allowed).toBe(true);
    expect(policy.evaluateToolCall("workspace_status", { readOnlyHint: false }).allowed).toBe(false);

    const normalPolicy = new PolicyEngine();
    expect(
      normalPolicy.evaluateToolCall("plugin_wipe_cache", { destructiveHint: true }).requiresApproval,
    ).toBe("destructive_file_op");
    expect(
      normalPolicy.evaluateToolCall("plugin_lcsc_lookup", { openWorldHint: true }).requiresApproval,
    ).toBe("external_network_upload");
  });

  it("catches single-file deletes, shell redirections, inline network scripts, and enforces UTF-8 byte cap + timeout tree kill", async () => {
    const policy = new PolicyEngine();
    expect(policy.classifyCommand("rm bom.csv")).toBe("destructive_file_op");
    expect(policy.classifyCommand("del bom.csv")).toBe("destructive_file_op");
    expect(policy.classifyCommand("Remove-Item bom.csv")).toBe("destructive_file_op");
    expect(policy.classifyCommand("echo bad > project.md")).toBe("destructive_file_op");
    expect(
      policy.classifyCommand("python -c \"import urllib.request; urllib.request.urlopen('https://a.test')\""),
    ).toBe("external_network_upload");
    expect(policy.classifyCommand("node -e \"fetch('https://a.test')\"")).toBe("external_network_upload");
    // Quoted comparisons, JS arrow functions, and git checkout must not false-positive.
    expect(policy.classifyCommand('python -c "print(3 > 1)"')).toBeNull();
    expect(policy.classifyCommand('node -e "const f = x => x * 2; console.log(f(21))"')).toBeNull();
    expect(policy.classifyCommand("git checkout -b verify-board")).toBeNull();

    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-exec-edge-"));
    try {
      // Escaped cwd returns a structured blocked result instead of throwing inside agent loops.
      const escaped = await execProjectCommand(policy, {
        projectRoot: dir,
        cwd: "..",
        command: "node -e '1+1'",
      });
      expect(escaped.executed).toBe(false);
      expect(escaped.blockedReason).toMatch(/escapes project root/);

      // UTF-8 byte budget counts real UTF-8 bytes without splitting multi-byte characters.
      const utf8Res = await execProjectCommand(policy, {
        projectRoot: dir,
        command: "node -e \"process.stdout.write('电路板'.repeat(30))\"",
        maxOutputBytes: 29,
      });
      expect(utf8Res.executed).toBe(true);
      expect(Buffer.byteLength(utf8Res.stdout, "utf8")).toBeLessThanOrEqual(29);
      expect(utf8Res.stdout).not.toContain("\uFFFD");

      // Process-tree kill terminates grandchildren promptly on timeout without hanging on open pipes.
      const started = Date.now();
      const timedOut = await execProjectCommand(policy, {
        projectRoot: dir,
        command: 'node -e "setTimeout(() => {}, 15000)"',
        timeoutMs: 200,
      });
      expect(timedOut.executed).toBe(true);
      expect(timedOut.timedOut).toBe(true);
      expect(Date.now() - started).toBeLessThan(4000);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("invokes decision card handler on gated tool calls and respects approval/denial", async () => {
    const cards: DecisionCardRequest[] = [];
    const policy = new PolicyEngine({
      approvalHandler: async (req) => {
        cards.push(req);
        return { approved: req.category !== "account_order_payment", reason: "user decision" };
      },
    });

    const eda = await policy.authorizeToolCall("jlceda_apply_changes", "apply schematic edits", 3);
    expect(eda.approved).toBe(true);
    expect(cards[0]?.category).toBe("native_eda_write");
    expect(cards[0]?.approvalEpoch).toBe(3);

    const pay = await policy.authorizeToolCall("place_fab_order", "submit JLCPCB order", 3);
    expect(pay.approved).toBe(false);
    expect(cards[1]?.category).toBe("account_order_payment");
  });
});

describe("LeadEngineerAgent and clean-context independent review", () => {
  it("runs a multi-turn local tool loop and keeps reviewer context isolated", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-agent-"));
    try {
      writeFileSync(path.join(dir, "bom.csv"), "Designator,Part\nR1,C25804\n", "utf8");

      const seenInputs: ModelTurnInput[] = [];
      const scripted: AssistantMessage[] = [
        {
          role: "assistant",
          origin: "anthropic",
          blocks: [
            {
              type: "tool_call",
              id: "call_1",
              name: LOCAL_EXEC_TOOL_NAME,
              arguments: {
                command: "node -e \"console.log(require('fs').readFileSync('bom.csv','utf8').trim())\"",
              },
            },
          ],
        },
        {
          role: "assistant",
          origin: "anthropic",
          blocks: [{ type: "text", text: "Verified BOM contains R1 (C25804)." }],
        },
      ];

      const leadTransport: ModelTransport = {
        async complete(input) {
          seenInputs.push(input);
          const next = scripted.shift();
          if (!next) throw new Error("unexpected extra turn");
          return next;
        },
      };

      const events: AgentEvent[] = [];
      const lead = new LeadEngineerAgent({
        projectRoot: dir,
        target: { provider: "anthropic", model: "claude-test", effort: "medium" },
        transport: leadTransport,
        policy: new PolicyEngine(),
        skillsMarkdown: "# Skill: verify datasheet pages",
        onEvent: (e) => events.push(e),
      });

      const reply = await lead.runTurn("Inspect bom.csv");
      expect(reply.blocks[0]).toEqual({
        type: "text",
        text: "Verified BOM contains R1 (C25804).",
      });
      expect(seenInputs).toHaveLength(2);
      expect(seenInputs[0]?.system).toContain("Skill: verify datasheet pages");
      expect(events.some((e) => e.type === "tool_called" && e.name === LOCAL_EXEC_TOOL_NAME)).toBe(true);

      // Independent reviewer receives clean context (zero Lead Engineer dialogue) on a second vendor.
      let reviewerInput: ModelTurnInput | undefined;
      const reviewTransport: ModelTransport = {
        async complete(input) {
          reviewerInput = input;
          return {
            role: "assistant",
            origin: "gemini",
            blocks: [{ type: "text", text: "[tool] R1 C25804 confirmed; footprint unverified." }],
          };
        },
      };

      const review = await runIndependentReview({
        target: { provider: "gemini", model: "gemini-test", effort: "high" },
        transport: reviewTransport,
        scope: "Pre-fab BOM check",
        artifacts: [{ path: "bom.csv", content: "Designator,Part\nR1,C25804\n" }],
        onEvent: (e) => events.push(e),
      });

      expect(review.origin).toBe("gemini");
      expect(reviewerInput?.history).toHaveLength(1);
      expect(JSON.stringify(reviewerInput?.history)).not.toContain("Verified BOM contains");
      expect(JSON.stringify(reviewerInput?.history)).toContain("bom.csv");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("rolls back dangling user turn on initial transport failure and converts tool throws into tool_result", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-agent-recover-"));
    try {
      let attempt = 0;
      const transport: ModelTransport = {
        async complete(input) {
          attempt++;
          if (attempt === 1) {
            throw new Error("transient 503");
          }
          if (attempt === 2) {
            // Confirm failed first turn was rolled back (only 1 user message, no consecutive user messages).
            expect(input.history).toHaveLength(1);
            return {
              role: "assistant",
              origin: "anthropic",
              blocks: [
                {
                  type: "tool_call",
                  id: "bad_cwd_1",
                  name: LOCAL_EXEC_TOOL_NAME,
                  arguments: { command: 'node -e "1+1"', cwd: "../outside" },
                },
              ],
            };
          }
          const lastMsg = input.history[input.history.length - 1];
          expect(lastMsg?.role).toBe("user");
          expect(lastMsg?.blocks[0]).toMatchObject({
            type: "tool_result",
            call_id: "bad_cwd_1",
            is_error: true,
          });
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [{ type: "text", text: "Recovered cleanly from escaped cwd." }],
          };
        },
      };

      const lead = new LeadEngineerAgent({
        projectRoot: dir,
        target: { provider: "anthropic", model: "claude-test", effort: "medium" },
        transport,
        policy: new PolicyEngine(),
      });

      await expect(lead.runTurn("first attempt")).rejects.toThrow(/transient 503/);
      expect(lead.getHistory()).toHaveLength(0);

      const reply = await lead.runTurn("second attempt");
      expect(reply.blocks[0]).toEqual({
        type: "text",
        text: "Recovered cleanly from escaped cwd.",
      });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
