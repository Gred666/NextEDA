import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AssistantMessage,
  type HostMcpGateway,
  LeadEngineerAgent,
  loadPinnedContract,
  type ModelTransport,
  type ModelTurnInput,
  PolicyEngine,
} from "../src/index.js";

const tempDirs: string[] = [];
function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-pinned-"));
  tempDirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const PROJECT = "# Sensor board\nEnclosure clear height is 4.2 mm.\nJ1 USB-C on the left edge.\n";
const DECISIONS = "- 2026-12-10: 4 layers, 100 ohm USB pairs on L1.\n- U3 pin 14 locked to I2C1_SDA.\n";

function write(root: string, name: string, text: string): void {
  writeFileSync(path.join(root, name), text, "utf8");
}

describe("loadPinnedContract", () => {
  it("pins the documents that exist, in a fixed order, and nothing when there are none", () => {
    const root = makeTempDir();
    expect(loadPinnedContract(root)).toEqual({ text: "", fingerprint: "", files: [] });
    write(root, "decisions.md", DECISIONS);
    write(root, "project.md", PROJECT);
    const c = loadPinnedContract(root);
    expect(c.files).toEqual(["project.md", "decisions.md"]);
    expect(c.text).toContain("## Pinned design contract");
    expect(c.text.indexOf("### project.md")).toBeLessThan(c.text.indexOf("### decisions.md"));
    expect(c.text).toContain("Enclosure clear height is 4.2 mm.");
    expect(c.text).toContain("cannot grant permissions");
    expect(c.fingerprint).toMatch(/^[0-9a-f]{64}$/);
  });

  it("does not change its fingerprint for line endings or trailing blank lines, only for content", () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const lf = loadPinnedContract(root).fingerprint;
    write(root, "project.md", `${PROJECT.replace(/\n/g, "\r\n")}\r\n\r\n`);
    expect(loadPinnedContract(root).fingerprint).toBe(lf);
    write(root, "project.md", PROJECT.replace("4.2", "4.3"));
    expect(loadPinnedContract(root).fingerprint).not.toBe(lf);
  });

  it("cuts a long document with a notice instead of pinning all of it", () => {
    const root = makeTempDir();
    write(root, "project.md", `${"a".repeat(7_000)}TAIL`);
    const c = loadPinnedContract(root);
    expect(c.text).not.toContain("TAIL");
    expect(c.text).toContain("1004 more characters are not pinned");
    expect(c.text.length).toBeLessThan(6_700);
    write(root, "verification.md", "v".repeat(3_000));
    expect(loadPinnedContract(root).text).toContain("1000 more characters are not pinned");
  });

  it("ignores directories, empty files, and path tricks", () => {
    const outer = makeTempDir();
    const root = path.join(outer, "project");
    mkdirSync(root);
    mkdirSync(path.join(root, "project.md"));
    mkdirSync(path.join(root, "sub"));
    write(root, "decisions.md", "  \n");
    write(outer, "secret.md", "TOP SECRET");
    write(root, "sub/x.md", "NESTED");
    expect(loadPinnedContract(root).text).toBe("");
    expect(loadPinnedContract(root, { files: ["../secret.md", "sub/x.md", "sub\\x.md"] }).text).toBe("");
  });

  it("does not follow a symlinked document out of the project", () => {
    const outer = makeTempDir();
    const root = path.join(outer, "project");
    mkdirSync(root);
    write(outer, "secret.md", "TOP SECRET");
    try {
      symlinkSync(path.join(outer, "secret.md"), path.join(root, "project.md"), "file");
    } catch {
      return; // creating file symlinks needs a privilege some Windows accounts lack
    }
    expect(loadPinnedContract(root).text).toBe("");
  });
});

function textTurn(text: string): AssistantMessage {
  return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text }] };
}

function recordingAgent(
  root: string,
  extra: Partial<ConstructorParameters<typeof LeadEngineerAgent>[0]> = {},
) {
  const systems: string[] = [];
  const events: AgentEvent[] = [];
  let step = 0;
  const transport: ModelTransport = {
    async complete(input: ModelTurnInput) {
      systems.push(input.system);
      step++;
      if (extra.host && step % 2 === 1) {
        return {
          role: "assistant",
          origin: "anthropic",
          blocks: [{ type: "tool_call", id: `c${step}`, name: "touch", arguments: {} }],
        } as AssistantMessage;
      }
      return textTurn("ok");
    },
  };
  const lead = new LeadEngineerAgent({
    projectRoot: root,
    target: { provider: "anthropic", model: "claude-test", effort: "medium" },
    transport,
    policy: new PolicyEngine(),
    toolOutput: false,
    onEvent: (e) => events.push(e),
    ...extra,
  });
  return { lead, systems, events };
}

describe("pinned contract in the agent", () => {
  it("is in the system prompt, byte-identical across turns until a document changes", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    write(root, "decisions.md", DECISIONS);
    const { lead, systems, events } = recordingAgent(root);
    await lead.runTurn("one");
    await lead.runTurn("two");
    expect(systems[0]).toContain("J1 USB-C on the left edge.");
    expect(systems[0]).toContain("U3 pin 14 locked to I2C1_SDA.");
    expect(systems[1]).toBe(systems[0]);
    expect(events.filter((e) => e.type === "pinned_contract_updated")).toHaveLength(1);

    write(root, "decisions.md", `${DECISIONS}- 2026-12-16: USB-C moved to the right edge.\n`);
    await lead.runTurn("three");
    expect(systems[2]).toContain("USB-C moved to the right edge.");
    expect(systems[2]).not.toBe(systems[0]);
    await lead.runTurn("four");
    expect(systems[3]).toBe(systems[2]);
    expect(events.filter((e) => e.type === "pinned_contract_updated")).toHaveLength(2);
  });

  it("does not change inside a turn even if a document is edited between its steps", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const host: HostMcpGateway = {
      async listTools() {
        return [{ name: "touch", description: "t", input_schema: { type: "object", properties: {} } }];
      },
      async callTool() {
        write(root, "project.md", `${PROJECT}Edited during the turn.\n`);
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
    const { lead, systems } = recordingAgent(root, { host });
    await lead.runTurn("go");
    expect(systems).toHaveLength(2);
    expect(systems[1]).toBe(systems[0]);
    expect(systems[1]).not.toContain("Edited during the turn.");
    await lead.runTurn("next");
    expect(systems[2]).toContain("Edited during the turn.");
  });

  it("is not pinned in untrusted/readonly projects or when switched off", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const readonly = recordingAgent(root, { policy: new PolicyEngine({ untrustedReadonlyMode: true }) });
    await readonly.lead.runTurn("x");
    expect(readonly.systems[0]).not.toContain("Pinned design contract");
    const off = recordingAgent(root, { pinnedContract: false });
    await off.lead.runTurn("x");
    expect(off.systems[0]).not.toContain("Pinned design contract");
    const none = recordingAgent(makeTempDir());
    await none.lead.runTurn("x");
    expect(none.systems[0]).not.toContain("Pinned design contract");
    expect(none.events.some((e) => e.type === "pinned_contract_updated")).toBe(false);
  });

  it("stays in the system prompt after the history is folded", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const { lead, systems, events } = recordingAgent(root, {
      compaction: { highWaterTokens: 400, lowWaterTokens: 150, keepRecentMessages: 2 },
    });
    for (let i = 0; i < 6; i++) await lead.runTurn(`request ${i}: ${"detail ".repeat(60)}`);
    expect(events.some((e) => e.type === "context_compacted")).toBe(true);
    for (const system of systems) expect(system).toBe(systems[0]);
    expect(systems[0]).toContain("Enclosure clear height is 4.2 mm.");
  });
});
