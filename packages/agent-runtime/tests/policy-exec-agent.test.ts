import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { LeadEngineerAgent } from "../src/agent.js";
import type { AgentEvent } from "../src/agent-events.js";
import { execProjectCommand, resolveContainedCwd } from "../src/exec.js";
import type { HostMcpGateway, HostToolResult } from "../src/mcp-client.js";
import type { ModelTransport } from "../src/models/client.js";
import type { AssistantMessage, ModelTurnInput } from "../src/models/types.js";
import { LOCAL_EXEC_TOOL_NAME } from "../src/own-tools.js";
import { type DecisionCardRequest, PolicyEngine } from "../src/policy.js";
import { runIndependentReview } from "../src/sub-agent.js";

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
        guard: "none",
        projectRoot: dir,
        command: "curl https://example.com",
      });
      expect(blocked.executed).toBe(false);
      expect(blocked.blockedCategory).toBe("external_network_upload");

      // Safe local compute inside project root runs freely.
      const ok = await execProjectCommand(policy, {
        guard: "none",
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

  // Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
  it("catches single-file deletes, shell redirections, inline network scripts, and enforces UTF-8 byte cap + timeout tree kill", {
    timeout: 30_000,
  }, async () => {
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
        guard: "none",
        projectRoot: dir,
        cwd: "..",
        command: "node -e '1+1'",
      });
      expect(escaped.executed).toBe(false);
      expect(escaped.blockedReason).toMatch(/escapes project root/);

      // UTF-8 byte budget counts real UTF-8 bytes without splitting multi-byte characters.
      const utf8Res = await execProjectCommand(policy, {
        guard: "none",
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
        guard: "none",
        projectRoot: dir,
        command: 'node -e "setTimeout(() => {}, 15000)"',
        timeoutMs: 200,
      });
      expect(timedOut.executed).toBe(true);
      expect(timedOut.timedOut).toBe(true);
      expect(Date.now() - started).toBeLessThan(4000);
    } finally {
      // The killed command may hold its folder a moment longer.
      rmSync(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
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

    const promote = await policy.authorizeToolCall("workspace_promote_workcopy", "write the board back", 3);
    expect(promote.approved).toBe(true);
    expect(cards[0]?.category).toBe("native_eda_write");
    expect(cards[0]?.approvalEpoch).toBe(3);

    // A plugin's tool goes by what it says of itself, whoever made it; its name says nothing.
    const apply = "nexteda_eda_jlceda__jlceda_apply_changes";
    expect((await policy.authorizeToolCall(apply, "edit a work copy", 3)).approved).toBe(true);
    expect(cards).toHaveLength(1);
    await policy.authorizeToolCall("acme_fab__order", "order", 3, { destructiveHint: true });
    expect(cards[1]?.category).toBe("destructive_file_op");

    const pay = await policy.authorizeCommand("jlcpcb-order checkout --pay", "submit JLCPCB order", 3);
    expect(pay.approved).toBe(false);
    expect(cards[2]?.category).toBe("account_order_payment");
  });
});

describe("LeadEngineerAgent and clean-context independent review", () => {
  // Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
  it("runs a multi-turn local tool loop and keeps reviewer context isolated", {
    timeout: 30_000,
  }, async () => {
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
        commandGuard: "none",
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
        commandGuard: "none",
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

// Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
describe("Local command output on Windows", { timeout: 30_000 }, () => {
  // Commands run in a hidden console that uses the system OEM code page, as chcp.com reports there.
  const hiddenConsoleCodePage =
    process.platform === "win32"
      ? Number(
          /(\d+)\s*$/.exec(execFileSync("chcp.com", { windowsHide: true, encoding: "latin1" }).trim())?.[1],
        )
      : Number.NaN;

  it.runIf(process.platform === "win32")("decodes Chinese output from Python as UTF-8", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-exec-utf8-"));
    try {
      const py = await execProjectCommand(new PolicyEngine(), {
        guard: "none",
        projectRoot: dir,
        // "µ" has no GBK or cp1252 byte, so without UTF-8 stdio Python dies with UnicodeEncodeError.
        command: `python -c "print('电阻 R1 4.7µF')"`,
      });
      expect(py.stdout.trim()).toBe("电阻 R1 4.7µF");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  // Only a Chinese system code page can encode the text at all; elsewhere cmd writes "??".
  it.runIf(hiddenConsoleCodePage === 936)("decodes cmd builtin output written in GBK", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-exec-gbk-"));
    try {
      const echo = await execProjectCommand(new PolicyEngine(), {
        guard: "none",
        projectRoot: dir,
        command: "echo 电容",
      });
      expect(echo.stdout.trim()).toBe("电容");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("Host baton check before local commands", () => {
  const execTurns = (): ModelTransport => {
    let step = 0;
    return {
      async complete(): Promise<AssistantMessage> {
        step++;
        if (step === 1) {
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [
              { type: "tool_call", id: "e1", name: LOCAL_EXEC_TOOL_NAME, arguments: { command: "echo hi" } },
            ],
          };
        }
        return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "done" }] };
      },
    };
  };

  it("fails closed when the host cannot report the baton", async () => {
    // A host that errors on workspace_status (e.g. a file locked by the EDA while the user edits)
    // leaves the baton unknown; running scripts then could overwrite the user's manual edits.
    const failures: Array<() => Promise<HostToolResult>> = [
      async () => ({ isError: true, text: "fingerprint scan failed: sharing violation" }),
      async () => ({ isError: false, text: "not json" }),
      async () => {
        throw new Error("host process exited");
      },
    ];
    for (const status of failures) {
      const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-baton-"));
      try {
        const host: HostMcpGateway = {
          listTools: async () => [],
          callTool: async () => status(),
          listResources: async () => [],
          readResource: async () => "",
          close: async () => {},
        };
        const events: AgentEvent[] = [];
        const agent = new LeadEngineerAgent({
          commandGuard: "none",
          projectRoot: dir,
          target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
          transport: execTurns(),
          policy: new PolicyEngine(),
          host,
          onEvent: (e) => events.push(e),
        });
        await agent.runTurn("Run echo");
        expect(events.some((e) => e.type === "tool_blocked" && e.name === LOCAL_EXEC_TOOL_NAME)).toBe(true);
      } finally {
        rmSync(dir, { recursive: true, force: true });
      }
    }
  });
});

describe("Decision card for host tools", () => {
  it("shows the tool arguments the user is approving", async () => {
    // Approving "workspace_promote_workcopy" without seeing runId / expectedEpoch is approving blind.
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-card-"));
    try {
      const cards: DecisionCardRequest[] = [];
      let step = 0;
      const transport: ModelTransport = {
        async complete(): Promise<AssistantMessage> {
          step++;
          if (step === 1) {
            return {
              role: "assistant",
              origin: "anthropic",
              blocks: [
                {
                  type: "tool_call",
                  id: "p1",
                  name: "workspace_promote_workcopy",
                  arguments: { runId: "run-7", expectedEpoch: 3 },
                },
              ],
            };
          }
          return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "done" }] };
        },
      };
      const host: HostMcpGateway = {
        listTools: async () => [
          {
            name: "workspace_promote_workcopy",
            description: "promote",
            input_schema: { type: "object" },
            annotations: { destructiveHint: true },
          },
        ],
        callTool: async () => ({ isError: false, text: "{}" }),
        listResources: async () => [],
        readResource: async () => "",
        close: async () => {},
      };
      const agent = new LeadEngineerAgent({
        commandGuard: "none",
        projectRoot: dir,
        target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
        transport,
        policy: new PolicyEngine({
          approvalHandler: async (card) => {
            cards.push(card);
            return { approved: false, reason: "no" };
          },
        }),
        host,
      });
      await agent.runTurn("Promote it");
      expect(cards).toHaveLength(1);
      expect(cards[0]?.summary).toContain('"runId":"run-7"');
      expect(cards[0]?.summary).toContain('"expectedEpoch":3');
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("Host-confirmed tools", () => {
  it("does not show a second card when the host asks the person itself", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-card-"));
    try {
      const cards: DecisionCardRequest[] = [];
      const calls: string[] = [];
      let step = 0;
      const transport: ModelTransport = {
        async complete(): Promise<AssistantMessage> {
          step++;
          if (step === 1) {
            return {
              role: "assistant",
              origin: "anthropic",
              blocks: [
                {
                  type: "tool_call",
                  id: "p1",
                  name: "workspace_promote_workcopy",
                  arguments: { runId: "run-7", expectedEpoch: 3 },
                },
              ],
            };
          }
          return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "done" }] };
        },
      };
      const host: HostMcpGateway = {
        listTools: async () => [
          {
            name: "workspace_promote_workcopy",
            description: "promote",
            input_schema: { type: "object" },
            annotations: { destructiveHint: true },
          },
        ],
        callTool: async (name) => {
          calls.push(name);
          return { isError: false, text: "{}" };
        },
        hostConfirmsCall: (name) => name === "workspace_promote_workcopy",
        wantsReviewFirst: (name) => name === "workspace_promote_workcopy",
        listResources: async () => [],
        readResource: async () => "",
        close: async () => {},
      };
      const agent = new LeadEngineerAgent({
        commandGuard: "none",
        projectRoot: dir,
        target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
        transport,
        policy: new PolicyEngine({
          approvalHandler: async (card) => {
            cards.push(card);
            return { approved: false };
          },
        }),
        host,
      });
      await agent.runTurn("Promote it");
      expect(cards).toHaveLength(0);
      // Promoting is review-gated (#238): the runtime first reads the fingerprints to compare with a review.
      expect(calls).toEqual([
        "workspace_list_evidence",
        "workspace_fingerprints",
        "workspace_promote_workcopy",
      ]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("gates reclaiming the baton like a native EDA write when the host does not confirm it", () => {
    const policy = new PolicyEngine();
    expect(policy.evaluateToolCall("workspace_reclaim_from_user", { destructiveHint: false })).toEqual({
      allowed: false,
      requiresApproval: "native_eda_write",
    });
    expect(policy.evaluateToolCall("workspace_reclaim_from_user", undefined, true).allowed).toBe(true);
  });

  it("gates counting a colleague's records when the host does not ask the person itself", () => {
    const policy = new PolicyEngine();
    expect(policy.evaluateToolCall("workspace_confirm_signer")).toEqual({
      allowed: false,
      requiresApproval: "native_eda_write",
    });
    expect(policy.evaluateToolCall("workspace_confirm_signer", undefined, true).allowed).toBe(true);
  });

  it("still blocks host-confirmed writes in readonly mode and answers no without a card handler", async () => {
    const readonly = new PolicyEngine({ untrustedReadonlyMode: true });
    expect(
      readonly.evaluateToolCall("workspace_promote_workcopy", { readOnlyHint: false }, true).allowed,
    ).toBe(false);
    expect(
      await new PolicyEngine().confirmHostRequest({ tool: "workspace_promote_workcopy", message: "m" }),
    ).toBe(false);
  });
});

describe("Decision card attachment", () => {
  it("hands an opaque attachment to the card handler along with the host's own message", async () => {
    const seen: unknown[] = [];
    const policy = new PolicyEngine({
      approvalHandler: async (request) => {
        seen.push(request);
        return { approved: true };
      },
    });
    const attachment = { semanticDiff: { partsAdded: ["R1"] } };
    expect(
      await policy.confirmHostRequest({ tool: "workspace_promote_workcopy", message: "m", attachment }),
    ).toBe(true);
    expect(await policy.confirmHostRequest({ tool: "workspace_promote_workcopy", message: "n" })).toBe(true);
    expect(seen).toEqual([
      { category: "native_eda_write", action: "workspace_promote_workcopy", summary: "m", attachment },
      { category: "native_eda_write", action: "workspace_promote_workcopy", summary: "n" },
    ]);
  });
});

describe("Host confirmations without a category", () => {
  it("asks neutrally instead of calling them a file deletion", async () => {
    const seen: string[] = [];
    const policy = new PolicyEngine({
      approvalHandler: async (request) => {
        seen.push(request.category);
        return { approved: true };
      },
    });
    await policy.confirmHostRequest({ tool: "experience_write", message: "m" });
    await policy.confirmHostRequest({ message: "n" });
    expect(seen).toEqual(["host_confirmation", "host_confirmation"]);
  });
});

describe("Working directory containment", () => {
  it("accepts a project folder whose name starts with two dots and still rejects the parent", () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-cwd-"));
    try {
      mkdirSync(path.join(dir, "..rev-b"));
      expect(resolveContainedCwd(dir, "..rev-b")).toBe(path.join(realpathSync(dir), "..rev-b"));
      expect(() => resolveContainedCwd(dir, "..")).toThrow(/escapes project root/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
