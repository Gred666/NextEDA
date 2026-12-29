import { execFileSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type AssistantMessage,
  createRedactor,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  ModelRouter,
  type ModelTransport,
  type ModelTurnInput,
  PolicyEngine,
  ProviderRegistry,
  runSubAgent,
} from "../src/index.js";

// Made up, in the shapes of real ones.
const ZHIPU = "0123456789abcdef0123456789abcdef.AbCdEf0123456789";
const OPENAI = "sk-proj-Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8";
const OWN = "plain-value-of-the-app-key";

const dirs: string[] = [];
function tempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-redact-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  vi.unstubAllEnvs();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const say = (text: string): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "text", text }],
});
const use = (name: string, args: Record<string, unknown>): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "tool_call", id: `call-${name}`, name, arguments: args }],
});

/** Answers in turn and keeps every request as it was when sent. */
function scripted(...replies: AssistantMessage[]) {
  const requests: string[] = [];
  const transport: ModelTransport = {
    async complete(input: ModelTurnInput) {
      requests.push(JSON.stringify([input.system, input.history]));
      return replies.shift() ?? say("done");
    },
  };
  return { transport, requests };
}

const target = { provider: "anthropic", model: "claude-test" } as const;
const REVIEWER = {
  name: "reviewer",
  description: "r",
  mode: "subagent",
  source: "builtin",
  model: "claude-test",
  systemPrompt: "review",
  readOnly: true,
  maxTurns: 3,
} as const;

function lead(
  root: string,
  transport: ModelTransport,
  host?: HostMcpGateway,
  extra: Partial<ConstructorParameters<typeof LeadEngineerAgent>[0]> = {},
) {
  return new LeadEngineerAgent({
    projectRoot: root,
    target,
    transport,
    host,
    policy: new PolicyEngine({ approvalHandler: async () => ({ approved: true }) }),
    commandGuard: "none",
    sessionStore: new JsonlSessionStore(root, "s1"),
    ...extra,
  });
}

const sessionFile = (root: string) =>
  readFileSync(path.join(root, ".nexteda", "sessions", "s1.jsonl"), "utf8");

function fileHost(content: string, calls: string[] = []): HostMcpGateway {
  return {
    async listTools() {
      return [
        {
          name: "workspace_read_file",
          description: "read",
          input_schema: { type: "object" },
          annotations: { readOnlyHint: true },
        },
      ];
    },
    async callTool(name) {
      calls.push(name);
      return { isError: false, text: "", structuredContent: { content } };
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

function expectHidden(secret: string, ...texts: string[]) {
  for (const text of texts) {
    expect(text).not.toContain(secret);
    expect(text).toMatch(/\[hidden-secret:[0-9a-f]{8}\]/);
  }
}

describe("createRedactor", () => {
  const redact = createRedactor([OWN]).text;

  it.each([
    ["an app key by exact text", `x ${OWN} y`, OWN],
    ["a vendor prefix", `key is ${OPENAI}.`, OPENAI],
    ["a prefix after an escaped newline", JSON.stringify(`a\n${OPENAI}`), OPENAI],
    ["a Zhipu key with nothing naming it", `use ${ZHIPU}`, ZHIPU],
    ["a bearer token", "Authorization: Bearer abc123def456ghi789", "abc123def456ghi789"],
    ["a JWT", "eyJhbGciOiJI.eyJzdWIiOiIx.SflKxwRJSMeK", "eyJzdWIiOiIx"],
    ["a .env line", "DEEPSEEK_API_KEY=q8w7e6r5t4y3u2i1o0\n", "q8w7e6r5t4y3u2i1o0"],
    ["a config.json field", '{"apiKey": "q8w7e6r5t4y3u2i1o0"}', "q8w7e6r5t4y3u2i1o0"],
    ["that file as a JSON string", JSON.stringify('{"apiKey": "q8w7e6r5t4y3u2i1o0"}'), "q8w7e6r5t4"],
    [
      "a PEM key",
      "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEA0123456789abcdef\n-----END RSA PRIVATE KEY-----",
      "MIIEpAIBAAKCAQEA",
    ],
  ])("hides %s", (_what, input, secret) => expectHidden(secret, redact(input)));

  it("gives one value one placeholder, and leaves engineering text and examples alone", () => {
    const [a, b] = redact(`${OPENAI}\n${OPENAI}`).split("\n");
    expect(a).toBe(b);
    const kept = [
      "STM32F103C8T6 sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
      "commit 81809b58c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6 550e8400-e29b-41d4-a716-446655440000",
      "NET_SPI1_MOSI nexteda://run/review/r1/packets/power.json s1/call_01-0123456789ab.json",
      `API_KEY=your-api-key-here-123 token: process.env.TOKEN_V2 secret="\${APP_SECRET_2}" apiKey: <your key 1>`,
      "tokenSha256=9f86d081884c7d659a2feaa0c55ad015 max_tokens: 1234567890123456",
      '{"nextPageToken":"CAoQAhoLc3RhcnQ5OTk5","next_token":"CAoQAhoLc3RhcnQ5OTk5"}',
      "-----BEGIN PRIVATE KEY----- 这一行开头的是私钥",
    ].join("\n");
    expect(redact(kept)).toBe(kept);
  });

  // Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
  it("hides only key-shaped test values in the repository's own engineering files", {
    timeout: 30_000,
  }, () => {
    const repo = path.resolve(import.meta.dirname, "../../..");
    // `-z` returns raw NUL-separated paths even when `core.quotePath` is true (CI default for Chinese filenames).
    const files = execFileSync(
      "git",
      ["-c", "core.quotePath=false", "ls-files", "-z", "plugins", "testcases", "docs", "packages/*/src"],
      {
        cwd: repo,
        encoding: "utf8",
      },
    )
      .split("\0")
      .filter(
        (f) => f && !/\.(png|jpe?g|gif|ico|pdf|zip|gz|wasm|bin|xlsx|lock)$|lock\.(json|yaml)$/i.test(f),
      );
    expect(files.length).toBeGreaterThan(100);
    const clean = createRedactor([]).text;
    const hits = files.flatMap((file) => {
      const lines = readFileSync(path.join(repo, file), "utf8").split("\n");
      const after = clean(lines.join("\n")).split("\n");
      return after.flatMap((line, i) => (line === lines[i] ? [] : [file]));
    });
    // Key-shaped on purpose: the two keys of JLC's published signature example, and a leak sentinel.
    expect(hits).toEqual([
      "plugins/supply-jlcpcb/tests/stock_check.rs",
      "plugins/supply-jlcpcb/tests/stock_check.rs",
      "testcases/lib/records.test.mjs",
    ]);
  });

  it("keeps tool arguments valid when a value sits after an escaped newline", () => {
    const message = use("write", { content: "password:\nabc123def456ghi789" });
    expect(createRedactor([]).message(message)).toEqual(message);
  });

  it("leaves JSON text parseable when a secret's name is followed by an escaped newline", () => {
    // A tool result that is JSON is redacted as text, so the pattern meets `\n` and not a newline.
    const json = JSON.stringify({ content: "password:\nabc123def456ghi789" });
    expect(() => JSON.parse(createRedactor([]).text(json))).not.toThrow();
  });

  it("redacts tool arguments structurally without failing JSON.parse on escape or quote collisions", () => {
    const redactor = createRedactor(["ntoken_123456", "secret123\\", 'key":"val', 'a"b\\c\nd1234']);
    const msg = use("write", {
      newlineText: "line1\ntoken_123456",
      quotedText: 'secret123"',
      key: "val",
      rich: 'a"b\\c\nd1234',
      apiKey: "q8w7e6r5t4y3u2i1o0",
      headers: { Authorization: "Bearer abc123def456ghi789" },
      nextPageToken: "CAoQAhoLc3RhcnQ5OTk5",
    });
    const cleaned = redactor.message(msg);
    const block = cleaned.blocks[0];
    expect(block?.type).toBe("tool_call");
    if (block?.type === "tool_call") {
      expect(block.arguments.newlineText).toBe("line1\ntoken_123456");
      expect(block.arguments.quotedText).toBe('secret123"');
      expect(block.arguments.key).toBe("val");
      expect(block.arguments.rich).toMatch(/^\[hidden-secret:[0-9a-f]{8}\]$/);
      expect(block.arguments.apiKey).toMatch(/^\[hidden-secret:[0-9a-f]{8}\]$/);
      expect((block.arguments.headers as Record<string, unknown>).Authorization).toMatch(
        /^Bearer \[hidden-secret:[0-9a-f]{8}\]$/,
      );
      expect(block.arguments.nextPageToken).toBe("CAoQAhoLc3RhcnQ5OTk5");
    }
  });

  it("gives a known key with quotes or backslashes the same placeholder in plain text and JSON", () => {
    const tricky = 'pass"word\\1234';
    const clean = createRedactor([tricky]).text;
    const plain = clean(tricky);
    const inJson = JSON.parse(clean(JSON.stringify(tricky))) as string;
    expectHidden(tricky, plain, inJson);
    expect(inJson).toBe(plain);
  });

  it("cleans a key captured in a broken tool call snippet", () => {
    const brokenMsg: AssistantMessage = {
      role: "assistant",
      origin: "anthropic",
      blocks: [
        {
          type: "tool_call",
          id: "c1",
          name: "write",
          arguments: {},
          broken: `The last characters received were: {"apiKey":"${OPENAI}`,
        },
      ],
    };
    const cleaned = createRedactor([]).message(brokenMsg);
    const block = cleaned.blocks[0];
    expect(block?.type).toBe("tool_call");
    if (block?.type === "tool_call") {
      expectHidden(OPENAI, block.broken ?? "");
    }
  });

  it("leaves out a signed thinking block that holds a key, rather than editing it", () => {
    const thinking = (text: string) => ({ type: "thinking" as const, payload: { thinking: text } });
    const kept = createRedactor([]).message({ ...say("ok"), blocks: [thinking(OPENAI), thinking("fine")] });
    expect(kept.blocks).toEqual([thinking("fine")]);
  });

  it("cleans plain reasoning text in place, and leaves out a Gemini thought that holds a key", () => {
    const block = (kind: string) => ({ type: "thinking" as const, payload: { kind, text: `use ${OPENAI}` } });
    const kept = createRedactor([]).message({
      ...say("ok"),
      blocks: [block("reasoning_content"), block("gemini_thought")],
    });
    expect(kept.blocks).toHaveLength(1);
    expectHidden(OPENAI, JSON.stringify(kept.blocks));
  });

  it("stays linear on large input", () => {
    const clean = createRedactor([OWN]).text;
    for (const input of [
      "a".repeat(2 << 20),
      '{"net":"GND","x":1.5,"token":"ab"},'.repeat(65_000),
      "sk-eyJ-".repeat(300_000),
      "-----BEGIN PRIVATE KEY-----\n".repeat(75_000),
    ]) {
      const start = performance.now();
      clean(input);
      // Generous for a loaded CI machine; a quadratic pattern takes minutes here.
      expect(performance.now() - start).toBeLessThan(2_000);
    }
  });
});

describe("keys never reach the model or the session file", () => {
  it("cleans what the user types, and a .env read through the host", async () => {
    const root = tempDir();
    const { transport, requests } = scripted(use("workspace_read_file", { path: ".env" }));
    await lead(root, transport, fileHost(`ZHIPU_API_KEY=${ZHIPU}\n`)).runTurn(`my key is ${OPENAI}`);
    expectHidden(OPENAI, requests[0] as string, sessionFile(root));
    expectHidden(ZHIPU, requests[1] as string, sessionFile(root));
  });

  // Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
  it("cleans command output, and hides the app's own key by exact text", { timeout: 30_000 }, async () => {
    vi.stubEnv("SOME_API_KEY", OWN);
    const root = tempDir();
    writeFileSync(path.join(root, "config.txt"), `value ${OWN}`);
    const { transport, requests } = scripted(
      use("exec_project_command", { command: `node -p "require('fs').readFileSync('config.txt','utf8')"` }),
    );
    await lead(root, transport).runTurn("read it");
    expectHidden(OWN, requests[1] as string, sessionFile(root));
  });

  it("cleans a result before it is spilled to disk", async () => {
    const root = tempDir();
    const { transport, requests } = scripted(use("workspace_read_file", { path: "config.json" }));
    const content = `{"apiKey": "${OPENAI}"}\n${"R1 10k 0402\n".repeat(1_000)}`;
    await lead(root, transport, fileHost(content)).runTurn("read it");
    const spilled = path.join(root, ".nexteda", "tool-outputs", "s1");
    const [file] = readdirSync(spilled);
    expectHidden(OPENAI, readFileSync(path.join(spilled, file as string), "utf8"));
    // The request only carries a summary of so large a result.
    expect(requests[1]).not.toContain(OPENAI);
  });

  it("stops a loaded session from sending the keys it recorded", async () => {
    const root = tempDir();
    const store = new JsonlSessionStore(root, "s1");
    store.appendMessage({ role: "user", blocks: [{ type: "text", text: `key ${OPENAI}` }] });
    store.appendMessage(use("write", { path: ".env", content: `ZHIPU_API_KEY=${ZHIPU}` }));
    store.appendMessage({
      role: "user",
      blocks: [
        {
          type: "tool_result",
          call_id: "call-write",
          name: "write",
          is_error: false,
          blocks: [{ type: "text", text: ZHIPU }],
        },
      ],
    });
    const { transport, requests } = scripted();
    const agent = lead(root, transport);
    agent.loadSession();
    await agent.runTurn("go on");
    expectHidden(OPENAI, requests[0] as string);
    expectHidden(ZHIPU, requests[0] as string);
  });

  it("cleans a subagent's brief, artifacts and tool results", async () => {
    const { transport, requests } = scripted(use("workspace_read_file", { path: ".env" }));
    await runSubAgent({
      profile: REVIEWER,
      brief: `check ${OPENAI}`,
      artifacts: [{ path: "a.env", content: `K=${OPENAI}` }],
      target,
      transport,
      host: fileHost(`ZHIPU_API_KEY=${ZHIPU}`),
    });
    expectHidden(OPENAI, requests[0] as string);
    expectHidden(ZHIPU, requests[1] as string);
  });

  it("hides a router's literal key in the pinned contract, a handoff summary and a linked run file", async () => {
    const root = tempDir();
    writeFileSync(path.join(root, "project.md"), `gateway key ${OWN}`);
    const uri = "nexteda://run/review/1700000000000-0123abcd/a.log";
    const host: HostMcpGateway = {
      ...fileHost(""),
      async listTools() {
        return (await fileHost("").listTools()).map((tool) => ({ ...tool, name: "review__run" }));
      },
      async callTool() {
        return { isError: false, text: "ran", resourceLinks: [{ uri, name: "run" }] };
      },
      async readResourceContents() {
        return { text: `log ${OWN} end`, mimeType: "text/plain" };
      },
    };
    const { transport, requests } = scripted(
      use("review__run", {}),
      // The part asked for ends inside the key.
      use("read_run_file", { uri, limit: 12 }),
    );
    const registry = new ProviderRegistry([
      {
        id: "relay",
        name: "r",
        wireApi: "openai-chat-completions",
        baseUrl: "http://localhost:1",
        apiKeys: [OWN],
      },
    ]);
    const routing = { default: { provider: "relay", model: "m" } };
    const agent = lead(root, transport, host, {
      router: new ModelRouter({ registry, transport, routing, env: {} }),
    });
    await agent.runTurn("go");
    agent.handoffPhase("layout", `the key was ${OWN}`);
    await agent.runTurn("next");
    expect(requests).toHaveLength(4);
    for (const request of requests) expect(request).not.toContain(OWN.slice(0, 8));
    expect(requests[2]).toContain("chars 0-12 of");
    expectHidden(OWN, requests[0] as string, sessionFile(root));
  });

  it("cleans the error text of a failed call, for the lead and a subagent", async () => {
    const host: HostMcpGateway = {
      ...fileHost(""),
      async callTool() {
        throw new Error(`cannot use ${OPENAI}`);
      },
    };
    const main = scripted(use("workspace_read_file", {}));
    await lead(tempDir(), main.transport, host).runTurn("go");
    expectHidden(OPENAI, main.requests[1] as string);
    const sub = scripted(use("workspace_read_file", {}));
    await runSubAgent({ profile: REVIEWER, brief: "b", target, transport: sub.transport, host });
    expectHidden(OPENAI, sub.requests[1] as string);
  });

  it("refuses a tool call whose arguments carry a placeholder", async () => {
    const root = tempDir();
    const calls: string[] = [];
    const { transport, requests } = scripted(
      use("workspace_read_file", { path: "[hidden-secret:0123abcd]" }),
    );
    await lead(root, transport, fileHost("x", calls)).runTurn("go");
    expect(calls).toEqual([]);
    expect(requests[1]).toContain("would destroy the real key");

    const sub = scripted(use("workspace_read_file", { path: "[hidden-secret:0123abcd]" }));
    await runSubAgent({
      profile: REVIEWER,
      brief: "b",
      target,
      transport: sub.transport,
      host: fileHost("x", calls),
    });
    expect(calls).toEqual([]);
    expect(sub.requests[1]).toContain("would destroy the real key");
  });
});
