import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AgentProfile,
  type AssistantMessage,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  type ModelTransport,
  type ModelTurnInput,
  PolicyEngine,
  READ_TOOL_OUTPUT_TOOL_NAME,
  runSubAgent,
  ToolOutputGate,
} from "../src/index.js";
import { outlineOf, readPart } from "../src/tool-output.js";

const tempDirs: string[] = [];
function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-tool-output-"));
  tempDirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function makeGate(projectRoot: string, extra: Partial<ConstructorParameters<typeof ToolOutputGate>[0]> = {}) {
  return new ToolOutputGate({ projectRoot, sessionId: "s1", untrustedReadonly: false, ...extra });
}

/** A board-like payload: 300 components with a long free-text field, well over any inline limit. */
function boardJson(count = 300): string {
  const components = Array.from({ length: count }, (_, i) => ({
    designator: `R${i}`,
    footprint: "0402",
    x: i * 1.5,
    y: i * 0.5,
    note: "n".repeat(40),
  }));
  return JSON.stringify({ board: "rev3-4layer", layers: 4, components, nets: ["GND", "3V3"] });
}

function outputsDir(root: string): string {
  return path.join(root, ".nexteda", "tool-outputs", "s1");
}

describe("ToolOutputGate", () => {
  it("keeps results up to the threshold inline and counts UTF-8 bytes, not characters", () => {
    const root = makeTempDir();
    const gate = makeGate(root, { thresholdBytes: 2_048 });
    const atLimit = "a".repeat(2_048);
    expect(gate.apply({ id: "c1", name: "t" }, atLimit, true)).toEqual({ text: atLimit });
    expect(gate.apply({ id: "c2", name: "t" }, `${atLimit}a`, true).spilled).toBeDefined();
    // 1000 Chinese characters are 3000 bytes: under a character count they would stay inline.
    const cjk = "电".repeat(1_000);
    expect(gate.apply({ id: "c3", name: "t" }, cjk, true).spilled?.bytes).toBe(3_000);
    expect(existsSync(path.join(root, ".nexteda", "tool-outputs", "s1"))).toBe(true);
  });

  it("writes the original bytes under .nexteda/tool-outputs/<session> and returns a deterministic summary", () => {
    const root = makeTempDir();
    const gate = makeGate(root);
    const payload = boardJson();
    const first = gate.apply({ id: "toolu_01/../x", name: "jlceda_read_board" }, payload, true);
    const second = gate.apply({ id: "toolu_01/../x", name: "jlceda_read_board" }, payload, true);
    expect(second).toEqual(first);
    expect(first.spilled?.bytes).toBe(Buffer.byteLength(payload));

    const files = readdirSync(outputsDir(root));
    expect(files).toHaveLength(1);
    expect(readFileSync(path.join(outputsDir(root), files[0] as string), "utf8")).toBe(payload);
    expect(files[0]).toMatch(/^toolu_01____x-[0-9a-f]{12}\.json$/);

    expect(first.text).toContain(`id: ${first.spilled?.id}`);
    expect(first.text).toContain("components: array(300) of {designator:");
    expect(first.text).toContain("layers: number");
    expect(first.text.length).toBeLessThan(2_600);
    expect(Buffer.byteLength(first.text)).toBeLessThan(Buffer.byteLength(payload) / 20);
  });

  it("shows head and tail for plain text and still spills it", () => {
    const root = makeTempDir();
    const gate = makeGate(root);
    const text = `${"HEAD-LINE\n"}${"mid line\n".repeat(2_000)}TAIL-LINE`;
    const out = gate.apply({ id: "c1", name: "exec" }, text, true);
    expect(out.text).toContain("plain text");
    expect(out.text).toContain("HEAD-LINE");
    expect(out.text).toContain("TAIL-LINE");
    const id = out.spilled?.id as string;
    expect(id).toMatch(/\.txt$/);
    expect(readFileSync(path.join(root, ".nexteda", "tool-outputs", id), "utf8")).toBe(text);
  });

  it("never spills exempt tools or the read-back tool itself", () => {
    const root = makeTempDir();
    const gate = makeGate(root, { exemptTools: ["workspace_read_file"] });
    const big = "x".repeat(20_000);
    expect(gate.apply({ id: "c1", name: "workspace_read_file" }, big, true).text).toBe(big);
    expect(gate.apply({ id: "c2", name: READ_TOOL_OUTPUT_TOOL_NAME }, big, true).text).toBe(big);
    expect(existsSync(path.join(root, ".nexteda"))).toBe(false);
  });

  it("falls back to a head/tail preview and writes nothing when the caller cannot read the file back", () => {
    const root = makeTempDir();
    const gate = makeGate(root);
    const out = gate.apply({ id: "c1", name: "t" }, boardJson(), false);
    expect(out.spilled).toBeUndefined();
    expect(out.text).toContain("[tool_output_truncated]");
    expect(out.text).toContain("no way to read it back");
    expect(existsSync(path.join(root, ".nexteda"))).toBe(false);
  });

  describe("read_tool_output", () => {
    function spilled(root: string, payload: string) {
      const gate = makeGate(root);
      const id = gate.apply({ id: "c1", name: "t" }, payload, true).spilled?.id as string;
      return { gate, id };
    }

    it("pages through the full text by character range without losing or repeating anything", () => {
      const root = makeTempDir();
      const payload = boardJson();
      const { gate, id } = spilled(root, payload);
      let rebuilt = "";
      let offset = 0;
      for (let guard = 0; guard < 100 && offset < payload.length; guard++) {
        const res = gate.read({ id, offset, limit: 7_000 });
        expect(res.isError).toBe(false);
        const m = /^\[tool_output id=\S+ chars (\d+)-(\d+) of (\d+)/.exec(res.text);
        expect(Number(m?.[3])).toBe(payload.length);
        const body = res.text.slice(res.text.indexOf("\n") + 1);
        rebuilt += offset === 0 ? body.slice(body.indexOf("\n") + 1) : body; // first page carries a Structure line
        offset = Number(m?.[2]);
      }
      expect(rebuilt).toBe(payload);
    });

    it("cuts nowhere inside a character: in the parts, around what a search finds, in the shape", () => {
      const text = `${"🔌".repeat(100)}x名x${"🔌".repeat(100)}`;
      const parts: string[] = [];
      for (let offset = 0; offset < text.length; ) {
        const { text: part } = readPart(text, { offset, limit: 15 }, "t", "It");
        parts.push(part.slice(part.indexOf("\n") + 1));
        offset = Number(/offset=(\d+)\]/.exec(part)?.[1] ?? text.length);
      }
      expect(parts.join("")).toBe(text);
      const shapes = ["k", "kk"].map((key) => outlineOf(JSON.stringify({ [key + "🔌".repeat(1_000)]: 1 })));
      expect(shapes[0]).toMatch(/^Structure: .*🔌…\nHead:/);
      const shown = [
        ...parts,
        ...shapes,
        readPart(text, { query: "名" }, "t", "It").text,
        readPart(text, { offset: 1 }, "t", "It").text,
      ];
      expect(shown.filter((part) => /\p{Surrogate}/u.test(part))).toEqual([]);
    });

    it("selects a JSON subtree by pointer, including escaped keys and string values", () => {
      const root = makeTempDir();
      const payload = JSON.stringify({
        "a/b": { "c~d": [10, 20, { deep: "value" }] },
        stdout: "line1\nline2",
        filler: "z".repeat(9_000),
      });
      const { gate, id } = spilled(root, payload);
      expect(gate.read({ id, pointer: "/a~1b/c~0d/2" }).text).toMatch(/\n\{"deep":"value"\}$/);
      expect(gate.read({ id, pointer: "/stdout" }).text).toMatch(/\nline1\nline2$/);
      expect(gate.read({ id, pointer: "/a~1b/c~0d/9" })).toMatchObject({ isError: true });
      expect(gate.read({ id, pointer: "/missing" })).toMatchObject({ isError: true });
      expect(gate.read({ id, pointer: "no-slash" })).toMatchObject({ isError: true });
    });

    it("rejects ids from another session, traversal, absolute paths and malformed ids", () => {
      const root = makeTempDir();
      const { gate, id } = spilled(root, boardJson());
      const file = id.split("/")[1] as string;
      writeFileSync(path.join(root, "secret.json"), "{}");
      for (const bad of [
        `other/${file}`,
        `s1/../../secret.json`,
        `../s1/${file}`,
        path.join(root, "secret.json"),
        `s1/${file.replace(".json", ".exe")}`,
        "",
      ]) {
        expect(gate.read({ id: bad }), bad).toMatchObject({ isError: true });
      }
      expect(gate.read({})).toMatchObject({ isError: true });
      expect(gate.read({ id: `s1/gone-000000000000.json` }).text).toMatch(/no longer exists/);
    });

    it("does not hand out another session's stored output", () => {
      const root = makeTempDir();
      const other = makeGate(root, { sessionId: "s2" });
      const foreignId = other.apply({ id: "c1", name: "t" }, boardJson(), true).spilled?.id as string;
      expect(other.read({ id: foreignId }).isError).toBe(false);
      const mine = makeGate(root);
      expect(mine.read({ id: foreignId })).toMatchObject({ isError: true });
    });

    it("refuses a symlinked output file", () => {
      const root = makeTempDir();
      const { gate, id } = spilled(root, boardJson());
      const file = path.join(root, ".nexteda", "tool-outputs", id);
      const secret = path.join(root, "secret.json");
      writeFileSync(secret, '{"secret":true}');
      rmSync(file);
      try {
        symlinkSync(secret, file, "file");
      } catch {
        return; // creating symlinks needs a privilege some Windows accounts lack
      }
      expect(gate.read({ id })).toMatchObject({ isError: true });
    });
  });

  describe("untrusted/readonly projects", () => {
    it("never writes into the project and keeps only a preview without a cache directory", () => {
      const root = makeTempDir();
      const gate = makeGate(root, { untrustedReadonly: true });
      const out = gate.apply({ id: "c1", name: "t" }, boardJson(), true);
      expect(out.spilled).toBeUndefined();
      expect(out.text).toContain("may not write files");
      expect(readdirSync(root)).toEqual([]);
      expect(gate.read({ id: "s1/x-000000000000.json" })).toMatchObject({ isError: true });
    });

    it("spills into the app cache directory outside the project and reads it back", () => {
      const root = makeTempDir();
      const cache = makeTempDir();
      const gate = makeGate(root, { untrustedReadonly: true, readonlyCacheDir: cache });
      const payload = boardJson();
      const out = gate.apply({ id: "c1", name: "t" }, payload, true);
      expect(out.spilled).toBeDefined();
      expect(readdirSync(root)).toEqual([]);
      expect(readFileSync(path.join(cache, "tool-outputs", out.spilled?.id as string), "utf8")).toBe(payload);
      expect(gate.read({ id: out.spilled?.id, pointer: "/layers" }).text).toMatch(/\n4$/);
    });

    it("clears up after read-only sessions that ended long ago, and after nobody else", () => {
      const cache = makeTempDir();
      const outputs = path.join(cache, "tool-outputs");
      const elsewhere = makeTempDir();
      writeFileSync(path.join(elsewhere, "mine.txt"), "x");
      const put = (name: string, days: number) => {
        const dir = path.join(outputs, name);
        mkdirSync(dir, { recursive: true });
        writeFileSync(path.join(dir, "a.txt"), "x");
        const at = new Date(Date.now() - days * 24 * 60 * 60 * 1000);
        utimesSync(dir, at, at);
      };
      put("old", 8);
      put("recent", 6);
      put("s1", 30);
      put("not a session", 30);
      symlinkSync(elsewhere, path.join(outputs, "link"), "junction");
      writeFileSync(path.join(outputs, "file"), "x");
      utimesSync(path.join(outputs, "file"), new Date(0), new Date(0));
      const open = (untrustedReadonly: boolean) =>
        makeGate(makeTempDir(), { readonlyCacheDir: cache, untrustedReadonly });
      open(false);
      expect(readdirSync(outputs)).toContain("old");
      open(true);
      expect(readdirSync(outputs).sort()).toEqual(["file", "link", "not a session", "recent", "s1"]);
      expect(readdirSync(elsewhere)).toEqual(["mine.txt"]);
    });

    const DAY_MS = 24 * 60 * 60 * 1000;
    const age = (dir: string, days: number) => {
      const at = new Date(Date.now() - days * DAY_MS);
      utimesSync(dir, at, at);
    };
    const openReadOnly = (cache: string, sessionId = "s1") =>
      makeGate(makeTempDir(), { readonlyCacheDir: cache, untrustedReadonly: true, sessionId });

    it("removes only the files it puts there, and one folder it cannot remove does not keep the rest", () => {
      const cache = makeTempDir();
      const outputs = path.join(cache, "tool-outputs");
      const elsewhere = makeTempDir();
      writeFileSync(path.join(elsewhere, "mine.txt"), "x");
      // Sorts first, and cannot be removed: it holds things the gate never makes.
      const stuck = path.join(outputs, "a-stuck");
      mkdirSync(path.join(stuck, "folder"), { recursive: true });
      writeFileSync(path.join(stuck, "a.txt"), "x");
      symlinkSync(elsewhere, path.join(stuck, "link"), "junction");
      mkdirSync(path.join(outputs, "b-old"));
      writeFileSync(path.join(outputs, "b-old", "a.txt"), "x");
      age(stuck, 8);
      age(path.join(outputs, "b-old"), 8);
      openReadOnly(cache);
      expect(readdirSync(outputs)).toEqual(["a-stuck"]);
      expect(readdirSync(stuck).sort()).toEqual(["folder", "link"]);
      expect(readdirSync(elsewhere)).toEqual(["mine.txt"]);
    });

    it("clears nothing through a tool-outputs folder that is a link", () => {
      const cache = makeTempDir();
      const elsewhere = makeTempDir();
      const theirs = path.join(elsewhere, "Documents");
      mkdirSync(theirs);
      writeFileSync(path.join(theirs, "mine.txt"), "x");
      age(theirs, 30);
      symlinkSync(elsewhere, path.join(cache, "tool-outputs"), "junction");
      openReadOnly(cache);
      expect(readdirSync(theirs)).toEqual(["mine.txt"]);
    });

    it("keeps what a running session still reads back, however long ago it was written", () => {
      const cache = makeTempDir();
      const gate = openReadOnly(cache);
      const out = gate.apply({ id: "c1", name: "t" }, boardJson(), true);
      age(path.join(cache, "tool-outputs", "s1"), 8);
      expect(gate.read({ id: out.spilled?.id }).isError).toBe(false);
      openReadOnly(cache, "s2");
      expect(gate.read({ id: out.spilled?.id }).isError).toBe(false);
    });

    it("says why nothing could be kept without saying where the cache is", () => {
      const cache = makeTempDir();
      writeFileSync(path.join(cache, "tool-outputs"), "not a folder");
      const gate = openReadOnly(cache);
      const out = gate.apply({ id: "c1", name: "t" }, boardJson(), true);
      expect(out.text).toContain("cache folder cannot be written");
      expect(out.text).not.toContain(path.basename(cache));
      expect(() => gate.save("paste", "x")).toThrow(/^the application's cache folder cannot be written$/);
    });

    it("rejects a cache directory inside the project root", () => {
      const root = makeTempDir();
      expect(() =>
        makeGate(root, { untrustedReadonly: true, readonlyCacheDir: path.join(root, "cache") }),
      ).toThrow(/outside the project root/);
      expect(() => makeGate(root, { untrustedReadonly: true, readonlyCacheDir: root })).toThrow(
        /outside the project root/,
      );
      // A child folder whose name starts with ".." is still inside the project
      expect(() =>
        makeGate(root, { untrustedReadonly: true, readonlyCacheDir: path.join(root, "..cache") }),
      ).toThrow(/outside the project root/);
    });
  });

  it("does not follow a symlinked tool-outputs directory out of the project", () => {
    const root = makeTempDir();
    const elsewhere = makeTempDir();
    mkdirSync(path.join(root, ".nexteda"));
    try {
      symlinkSync(elsewhere, path.join(root, ".nexteda", "tool-outputs"), "junction");
    } catch {
      return;
    }
    const out = makeGate(root).apply({ id: "c1", name: "t" }, boardJson(), true);
    expect(out.spilled).toBeUndefined();
    expect(out.text).toContain("[tool_output_truncated]");
    expect(readdirSync(elsewhere)).toEqual([]);
  });

  it("includes stdout and stderr tail previews in spilled exec_project_command notices", () => {
    const root = makeTempDir();
    const gate = makeGate(root);
    const payload = JSON.stringify({
      executed: true,
      exitCode: 1,
      stdout: `${"build step ok\n".repeat(1_000)}FATAL: missing footprint U1\n`,
      stderr: `${"warning detail\n".repeat(200)}ERROR: DRC clearance violation\n`,
      timedOut: false,
    });
    const out = gate.apply({ id: "cmd_1", name: "exec_project_command" }, payload, true);
    expect(out.spilled).toBeDefined();
    expect(out.text).toContain("[tool_output_spilled]");
    expect(out.text).toContain("stdout tail:");
    expect(out.text).toContain("FATAL: missing footprint U1");
    expect(out.text).toContain("stderr tail:");
    expect(out.text).toContain("ERROR: DRC clearance violation");
    expect(out.text.length).toBeLessThan(3_000);
    // Deterministic across calls (cache prefix stability).
    expect(gate.apply({ id: "cmd_1", name: "exec_project_command" }, payload, true)).toEqual(out);
  });

  it("omits short stdout/stderr tail previews and leaves non-command JSON summaries unchanged", () => {
    const root = makeTempDir();
    const gate = makeGate(root);
    const onlyStdoutBig = JSON.stringify({
      executed: true,
      exitCode: 0,
      stdout: `${"ok\n".repeat(5_000)}END_OK\n`,
      stderr: "",
      timedOut: false,
    });
    const cmdOut = gate.apply({ id: "cmd_2", name: "exec_project_command" }, onlyStdoutBig, true);
    expect(cmdOut.text).toContain("stdout tail:");
    expect(cmdOut.text).toContain("END_OK");
    expect(cmdOut.text).not.toContain("stderr tail:");

    const boardOut = gate.apply({ id: "b_1", name: "jlceda_read_board" }, boardJson(), true);
    expect(boardOut.text).not.toContain("stdout tail:");
    expect(boardOut.text).not.toContain("stderr tail:");

    // Surrogate pair at the 600-char tail cut boundary must not emit a lone surrogate.
    const loneSurrogate = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;
    const emojiCmd = JSON.stringify({
      executed: true,
      exitCode: 0,
      stdout: `${"a".repeat(9_000)}🚀${"b".repeat(599)}`,
      stderr: "",
      timedOut: false,
    });
    const emojiOut = gate.apply({ id: "cmd_3", name: "exec_project_command" }, emojiCmd, true);
    expect(emojiOut.text).toContain("stdout tail:");
    expect(loneSurrogate.test(emojiOut.text)).toBe(false);
  });

  it("rejects a session id that could escape the folder", () => {
    expect(() => makeGate(makeTempDir(), { sessionId: "../evil" })).toThrow(/Invalid sessionId/);
  });
});

function fakeHost(payloads: Record<string, string>): HostMcpGateway {
  return {
    async listTools() {
      return Object.keys(payloads).map((name) => ({
        name,
        description: name,
        input_schema: { type: "object", properties: {} },
        annotations: { readOnlyHint: true },
      }));
    },
    async callTool(name) {
      const text = payloads[name] as string;
      return { isError: false, text, structuredContent: JSON.parse(text) as Record<string, unknown> };
    },
    async listResources() {
      return [];
    },
    async readResource() {
      return "";
    },
    async close() {},
  };
}

function lastToolResultText(input: ModelTurnInput): string {
  const last = input.history.at(-1);
  const block = last?.role === "user" ? last.blocks[0] : undefined;
  if (block?.type !== "tool_result") throw new Error("expected a tool_result");
  return block.blocks.map((b) => (b.type === "text" ? b.text : "")).join("\n");
}

function toolCallTurn(id: string, name: string, args: Record<string, unknown>): AssistantMessage {
  return {
    role: "assistant",
    origin: "anthropic",
    blocks: [{ type: "tool_call", id, name, arguments: args }],
  };
}
function textTurn(text: string): AssistantMessage {
  return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text }] };
}

describe("tool output gate inside the agent loop", () => {
  const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };

  it("replaces a huge host result by its summary, persists only the summary, and lets the model read it back", async () => {
    const root = makeTempDir();
    const payload = boardJson();
    const seen: ModelTurnInput[] = [];
    const script = [
      toolCallTurn("call_a", "jlceda_read_board", {}),
      toolCallTurn("call_b", READ_TOOL_OUTPUT_TOOL_NAME, { pointer: "/components/7" }),
      textTurn("done"),
    ];
    let step = 0;
    const events: AgentEvent[] = [];
    const store = new JsonlSessionStore(root, "s1");
    const transport: ModelTransport = {
      async complete(input) {
        seen.push({ ...input, history: structuredClone(input.history) });
        const turn = script[step++] as AssistantMessage;
        if (step === 2) {
          // The model has to quote the id it was given in the summary.
          const id = /id: (\S+)/.exec(lastToolResultText(input))?.[1];
          (turn.blocks[0] as { arguments: Record<string, unknown> }).arguments.id = id;
        }
        return turn;
      },
    };
    const lead = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: root,
      target,
      transport,
      policy: new PolicyEngine(),
      host: fakeHost({ jlceda_read_board: payload }),
      sessionStore: store,
      onEvent: (e) => events.push(e),
    });
    await lead.runTurn("read the board");

    const toolsSeen = seen[0]?.tools.map((t) => t.name);
    expect(toolsSeen).toContain(READ_TOOL_OUTPUT_TOOL_NAME);

    const firstResult = lastToolResultText(seen[1] as ModelTurnInput);
    expect(firstResult).toContain("tool_output_spilled");
    expect(firstResult.length).toBeLessThan(3_000);
    expect(firstResult).not.toContain("R250");

    const spillEvent = events.find((e) => e.type === "tool_output_spilled");
    expect(lastToolResultText(seen[2] as ModelTurnInput)).toContain('"designator":"R7"');
    expect(spillEvent).toMatchObject({ name: "jlceda_read_board", bytes: Buffer.byteLength(payload) });

    const jsonl = readFileSync(store.filePath, "utf8");
    expect(jsonl).not.toContain("R250");
    expect(jsonl.length).toBeLessThan(payload.length / 2);
    expect(readdirSync(outputsDir(root))).toHaveLength(1);
  });

  it("spills local command results too", async () => {
    const root = makeTempDir();
    let step = 0;
    let secondRequest: ModelTurnInput | undefined;
    const transport: ModelTransport = {
      async complete(input) {
        step++;
        if (step === 1) {
          return toolCallTurn("call_x", "exec_project_command", {
            command: `node -e "process.stdout.write('y'.repeat(30000))"`,
          });
        }
        secondRequest = input;
        return textTurn("ok");
      },
    };
    const lead = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: root,
      target,
      transport,
      policy: new PolicyEngine(),
    });
    await lead.runTurn("run it");
    const result = JSON.stringify(secondRequest?.history.at(-1));
    expect(result).toContain("tool_output_spilled");
    expect(result).toContain("stdout: string(30000 chars)");
    expect(result.length).toBeLessThan(3_000);
  });

  it("keeps everything inline when disabled", async () => {
    const root = makeTempDir();
    const payload = boardJson();
    let step = 0;
    let second: ModelTurnInput | undefined;
    const transport: ModelTransport = {
      async complete(input) {
        step++;
        if (step === 1) return toolCallTurn("call_a", "jlceda_read_board", {});
        second = input;
        return textTurn("ok");
      },
    };
    const lead = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: root,
      target,
      transport,
      policy: new PolicyEngine(),
      host: fakeHost({ jlceda_read_board: payload }),
      toolOutput: false,
    });
    await lead.runTurn("read");
    expect(JSON.stringify(second?.history.at(-1))).toContain("R250");
    expect(second?.history.at(-1)).toBeDefined();
    expect(existsSync(path.join(root, ".nexteda"))).toBe(false);
  });

  it("does not move results to disk when the profile cannot call the read-back tool", async () => {
    const root = makeTempDir();
    const payload = boardJson();
    let step = 0;
    let second: ModelTurnInput | undefined;
    const transport: ModelTransport = {
      async complete(input) {
        step++;
        if (step === 1) return toolCallTurn("call_a", "jlceda_read_board", {});
        second = input;
        return textTurn("ok");
      },
    };
    const profile: AgentProfile = {
      name: "narrow",
      description: "only reads boards",
      mode: "primary",
      model: "inherit",
      readOnly: false,
      systemPrompt: "narrow",
      maxTurns: 5,
      tools: ["jlceda_read_board"],
      source: "builtin",
    };
    const lead = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: root,
      target,
      transport,
      policy: new PolicyEngine(),
      host: fakeHost({ jlceda_read_board: payload }),
      profile,
    });
    await lead.runTurn("read");
    const result = JSON.stringify(second?.history.at(-1));
    expect(result).toContain("tool_output_truncated");
    expect(result).not.toContain("R250");
    expect(existsSync(path.join(root, ".nexteda"))).toBe(false);
  });

  it("lets a subagent spill into the lead's folder and read it back", async () => {
    const root = makeTempDir();
    const payload = boardJson();
    const gate = makeGate(root);
    let step = 0;
    let last: ModelTurnInput | undefined;
    const transport: ModelTransport = {
      async complete(input) {
        step++;
        last = input;
        if (step === 1) return toolCallTurn("call_a", "jlceda_read_board", {});
        return textTurn("ok");
      },
    };
    const profile: AgentProfile = {
      name: "reader",
      description: "reads",
      mode: "subagent",
      model: "inherit",
      systemPrompt: "read",
      maxTurns: 5,
      readOnly: true,
      source: "builtin",
    };
    await runSubAgent({
      profile,
      brief: "read the board",
      target,
      transport,
      projectRoot: root,
      host: fakeHost({ jlceda_read_board: payload }),
      toolOutput: gate,
    });
    expect(last?.tools.map((t) => t.name)).toContain(READ_TOOL_OUTPUT_TOOL_NAME);
    expect(JSON.stringify(last?.history.at(-1))).toContain("tool_output_spilled");
    expect(readdirSync(outputsDir(root))).toHaveLength(1);
  });
});
