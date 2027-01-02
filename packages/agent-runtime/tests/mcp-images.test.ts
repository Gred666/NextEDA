import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AssistantMessage,
  compactHistory,
  type HostMcpGateway,
  type HostToolResult,
  imageRelativePath,
  JsonlSessionStore,
  LeadEngineerAgent,
  MAX_TOOL_IMAGE_BYTES,
  ModelRouter,
  type ModelTransport,
  type ModelTurnInput,
  type NeutralMessage,
  OfficialSdkTransport,
  PolicyEngine,
  ProviderRegistry,
  StdioMcpClient,
} from "../src/index.js";

// #313：MCP 工具返回的图片交给模型；会话文件里只存路径与哈希；不收图的模型说清楚并退回文字；
// 折叠时已看过的旧图换成占位。

const HERE = path.dirname(fileURLToPath(import.meta.url));
const PKG_ROOT = path.resolve(HERE, "..");
const tempDirs: string[] = [];
function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-images-"));
  tempDirs.push(dir);
  return dir;
}
const servers: http.Server[] = [];
afterEach(() => {
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
  for (const s of servers.splice(0)) s.close();
});

/** A real 1x1 PNG, and a second, different image, as base64. */
const PNG_A =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const PNG_B =
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
const sha = (b64: string) => createHash("sha256").update(Buffer.from(b64, "base64")).digest("hex");

const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };

function toolCallTurn(id: string, name: string): AssistantMessage {
  return { role: "assistant", origin: "anthropic", blocks: [{ type: "tool_call", id, name, arguments: {} }] };
}
function textTurn(text: string): AssistantMessage {
  return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text }] };
}

function imageHost(results: Record<string, HostToolResult>): HostMcpGateway {
  return {
    async listTools() {
      return Object.keys(results).map((name) => ({
        name,
        description: name,
        input_schema: { type: "object", properties: {} },
        annotations: { readOnlyHint: true },
      }));
    },
    async callTool(name) {
      return results[name] ?? { isError: true, text: "unknown tool" };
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

/** A transport that calls the render tool once, then answers; it records every request. */
function renderOnce(seen: ModelTurnInput[]): ModelTransport {
  let step = 0;
  return {
    async complete(input) {
      seen.push({ ...input, history: structuredClone(input.history) });
      step++;
      return step === 1 ? toolCallTurn("c1", "render_board") : textTurn("looks fine");
    },
  };
}

describe("MCP image blocks", () => {
  // Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
  it("come back from a real stdio MCP server next to the text", { timeout: 30_000 }, async () => {
    const dir = makeTempDir();
    const sdk = (rel: string) =>
      JSON.stringify(pathToFileURL(path.join(PKG_ROOT, "node_modules/@modelcontextprotocol/sdk", rel)).href);
    const script = path.join(dir, "server.mjs");
    writeFileSync(
      script,
      `
import { Server } from ${sdk("dist/esm/server/index.js")};
import { StdioServerTransport } from ${sdk("dist/esm/server/stdio.js")};
import { CallToolRequestSchema, ListToolsRequestSchema } from ${sdk("dist/esm/types.js")};
const server = new Server({ name: "img", version: "0.1.0" }, { capabilities: { tools: {} } });
server.setRequestHandler(ListToolsRequestSchema, async () => ({
  tools: [{ name: "render_board", description: "render", inputSchema: { type: "object", properties: {} } }],
}));
server.setRequestHandler(CallToolRequestSchema, async () => ({
  content: [
    { type: "text", text: "top layer" },
    { type: "image", data: ${JSON.stringify(PNG_A)}, mimeType: "image/png" },
    { type: "image", data: ${JSON.stringify(PNG_B)}, mimeType: "image/png" },
  ],
}));
await server.connect(new StdioServerTransport());
`,
      "utf8",
    );
    const client = await StdioMcpClient.connect({ command: process.execPath, args: [script] });
    try {
      const res = await client.callTool("render_board", {});
      expect(res.text).toBe("top layer");
      expect(res.images).toEqual([
        { mimeType: "image/png", data: PNG_A },
        { mimeType: "image/png", data: PNG_B },
      ]);
    } finally {
      await client.close();
    }
  });

  it("reach the model inside the tool result, and the session file keeps only their path and hash", async () => {
    const root = makeTempDir();
    const seen: ModelTurnInput[] = [];
    const store = new JsonlSessionStore(root, "s1");
    const lead = new LeadEngineerAgent({
      projectRoot: root,
      target,
      transport: renderOnce(seen),
      policy: new PolicyEngine(),
      host: imageHost({
        render_board: { isError: false, text: "top layer", images: [{ mimeType: "image/png", data: PNG_A }] },
      }),
      sessionStore: store,
    });
    await lead.runTurn("check the layout");

    const last = seen[1]?.history.at(-1);
    expect(last?.role === "user" && last.blocks[0]).toMatchObject({
      type: "tool_result",
      blocks: [
        { type: "text", text: "top layer" },
        { type: "image", media_type: "image/png", data: PNG_A },
      ],
    });

    const jsonl = readFileSync(store.filePath, "utf8");
    expect(jsonl).not.toContain(PNG_A);
    expect(jsonl).toContain(`"sha256":"${sha(PNG_A)}"`);
    const file = path.join(root, ...imageRelativePath("image/png", sha(PNG_A)).split("/"));
    expect(readFileSync(file).toString("base64")).toBe(PNG_A);

    // 重启续接：从文件读回原图
    const reloaded = new JsonlSessionStore(root, "s1").load().history;
    expect(JSON.stringify(reloaded)).toContain(PNG_A);
  });

  it("turn into a note when the image is over the size limit", async () => {
    const root = makeTempDir();
    const seen: ModelTurnInput[] = [];
    const big = Buffer.alloc(MAX_TOOL_IMAGE_BYTES + 1).toString("base64");
    const lead = new LeadEngineerAgent({
      projectRoot: root,
      target,
      transport: renderOnce(seen),
      policy: new PolicyEngine(),
      host: imageHost({
        render_board: { isError: false, text: "", images: [{ mimeType: "image/png", data: big }] },
      }),
    });
    await lead.runTurn("check");
    const text = JSON.stringify(seen[1]?.history.at(-1));
    expect(text).toContain("image not attached: image/png, 5.0 MiB is over the 5.0 MiB limit");
    expect(text).not.toContain('"type":"image"');
  });
});

describe("session image files", () => {
  const withImage: NeutralMessage = {
    role: "user",
    blocks: [
      { type: "text", text: "see" },
      { type: "image", media_type: "image/png", data: PNG_A },
    ],
  };

  it("reads the image back from its file, and writes the same bytes only once", () => {
    const root = makeTempDir();
    const store = new JsonlSessionStore(root, "s1");
    store.appendMessage(withImage);
    store.appendMessage(withImage);
    store.appendCompaction(10, 5, [withImage]);
    expect(readFileSync(store.filePath, "utf8")).not.toContain(PNG_A);
    expect(new JsonlSessionStore(root, "s1").load().history).toEqual([withImage]);
  });

  it("gives a note for a missing or altered file, and never follows the path written in the record", () => {
    const root = makeTempDir();
    const store = new JsonlSessionStore(root, "s1");
    store.appendMessage(withImage);
    const file = path.join(root, ...imageRelativePath("image/png", sha(PNG_A)).split("/"));

    writeFileSync(file, Buffer.from(PNG_B, "base64"));
    const altered = new JsonlSessionStore(root, "s1").load().history[0];
    expect(altered?.role === "user" && altered.blocks[1]).toEqual({
      type: "text",
      text: `[image unavailable: ${imageRelativePath("image/png", sha(PNG_A))}]`,
    });

    rmSync(file);
    const secret = path.join(root, "secret.png");
    writeFileSync(secret, Buffer.from(PNG_A, "base64"));
    const raw = readFileSync(store.filePath, "utf8").replace(/"path":"[^"]+"/, '"path":"secret.png"');
    writeFileSync(store.filePath, raw);
    const missing = new JsonlSessionStore(root, "s1").load().history[0];
    expect(JSON.stringify(missing)).toContain("[image unavailable:");
    expect(JSON.stringify(missing)).not.toContain(PNG_A);
  });

  it("rewrites an image file left damaged by an interrupted write, so the next save is readable", () => {
    const root = makeTempDir();
    const file = path.join(root, ...imageRelativePath("image/png", sha(PNG_A)).split("/"));
    // 上次写到一半进程被关：文件名对，内容只有前几个字节
    new JsonlSessionStore(root, "s0").appendMessage(withImage);
    writeFileSync(file, Buffer.from(PNG_A, "base64").subarray(0, 8));

    const store = new JsonlSessionStore(root, "s1");
    store.appendMessage(withImage);
    expect(new JsonlSessionStore(root, "s1").load().history).toEqual([withImage]);
    expect(readFileSync(file).equals(Buffer.from(PNG_A, "base64"))).toBe(true);
  });

  it("still loads sessions written with the image inline", () => {
    const root = makeTempDir();
    const store = new JsonlSessionStore(root, "s1");
    store.appendMessage({ role: "user", blocks: [{ type: "text", text: "x" }] });
    store.appendMessage({ role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "ok" }] });
    const old = { seq: 9, ts: new Date().toISOString(), kind: "message", message: withImage };
    writeFileSync(store.filePath, `${readFileSync(store.filePath, "utf8")}${JSON.stringify(old)}\n`);
    expect(new JsonlSessionStore(root, "s1").load().history.at(-1)).toEqual(withImage);
    expect(existsSync(path.join(root, ".nexteda", "images"))).toBe(false);
  });
});

describe("models that take no image input", () => {
  async function fakeDeepSeek() {
    const bodies: Array<Record<string, unknown>> = [];
    const server = http.createServer((req, res) => {
      let raw = "";
      req.on("data", (c) => {
        raw += c;
      });
      req.on("end", () => {
        bodies.push(JSON.parse(raw));
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ choices: [{ index: 0, message: { role: "assistant", content: "ok" } }] }));
      });
    });
    servers.push(server);
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    return { bodies, baseUrl: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
  }

  async function renderWith(model: string, viaRouter = false) {
    const { bodies, baseUrl } = await fakeDeepSeek();
    const events: AgentEvent[] = [];
    // 上一轮工具返回的带图结果已经在会话里，这一轮接着问
    const root = makeTempDir();
    const store = new JsonlSessionStore(root, "s1");
    const earlier: NeutralMessage[] = [
      { role: "user", blocks: [{ type: "text", text: "check" }] },
      {
        role: "assistant",
        origin: "deepseek",
        blocks: [{ type: "tool_call", id: "c1", name: "render_board", arguments: {} }],
      },
      {
        role: "user",
        blocks: [
          {
            type: "tool_result",
            call_id: "c1",
            name: "render_board",
            is_error: false,
            blocks: [
              { type: "text", text: "top" },
              { type: "image", media_type: "image/png", data: PNG_A },
            ],
          },
        ],
      },
      { role: "assistant", origin: "deepseek", blocks: [{ type: "text", text: "rendered" }] },
    ];
    for (const msg of earlier) store.appendMessage(msg);
    const registry = new ProviderRegistry();
    const transport = new OfficialSdkTransport({ registry, env: { DEEPSEEK_API_KEY: "k" } });
    const router = viaRouter
      ? new ModelRouter({
          registry,
          transport,
          routing: { default: { provider: "deepseek", model } },
          env: { DEEPSEEK_API_KEY: "k" },
        })
      : undefined;
    const lead = new LeadEngineerAgent({
      projectRoot: root,
      target: { provider: "deepseek", model, effort: "medium", baseUrl },
      transport,
      ...(router ? { router } : {}),
      policy: new PolicyEngine(),
      sessionStore: store,
      onEvent: (e) => events.push(e),
    });
    lead.loadSession();
    await lead.runTurn("what do you see?");
    return { body: JSON.stringify(bodies[0]), events };
  }

  it("get a note in place of the image, and the runtime says so", async () => {
    const { body, events } = await renderWith("deepseek-v4-pro");
    expect(body).not.toContain(PNG_A);
    expect(body).not.toContain("image_url");
    expect(body).toContain(
      `[image not sent: model deepseek-v4-pro takes no image input (image/png, sha256 ${sha(PNG_A).slice(0, 12)})]`,
    );
    expect(events).toContainEqual({
      type: "images_withheld",
      role: "lead",
      provider: "deepseek",
      model: "deepseek-v4-pro",
      count: 1,
    });
  });

  it("are reported the same way when a router picks the model", async () => {
    const { body, events } = await renderWith("deepseek-v4-pro", true);
    expect(body).not.toContain(PNG_A);
    expect(events).toContainEqual(expect.objectContaining({ type: "images_withheld", count: 1 }));
  });

  it("leave a model that takes images alone", async () => {
    const { body, events } = await renderWith("deepseek-flash");
    expect(body).toContain("image_url");
    expect(body).toContain(PNG_A);
    expect(events.some((e) => e.type === "images_withheld")).toBe(false);
  });

  it("go by each provider's list; a provider without one takes images", () => {
    const registry = new ProviderRegistry();
    expect(registry.acceptsImages("deepseek", "deepseek-v4-pro")).toBe(false);
    expect(registry.acceptsImages("deepseek-anthropic", "deepseek-v4-pro")).toBe(false);
    expect(registry.acceptsImages("deepseek", "deepseek-flash")).toBe(true);
    expect(registry.acceptsImages("qwen", "qwen4-max")).toBe(true);
    expect(registry.acceptsImages("unregistered", "anything")).toBe(true);
  });
});

describe("folding", () => {
  const image = (data: string) => ({ type: "image" as const, media_type: "image/png", data });
  const bulk = "x".repeat(9_000);
  function history(): NeutralMessage[] {
    const out: NeutralMessage[] = [];
    for (let i = 0; i < 10; i++) {
      out.push({ role: "user", blocks: [{ type: "text", text: `turn ${i} ${bulk}` }, image(PNG_A)] });
      out.push({ role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: `reply ${i}` }] });
    }
    out.push({ role: "user", blocks: [{ type: "text", text: "new one" }, image(PNG_B)] });
    return out;
  }

  it("leaves every image alone below the high mark", () => {
    const h = history();
    const res = compactHistory("s", h, { highWaterTokens: 1_000_000, lowWaterTokens: 10_000 });
    expect(res.compacted).toBe(false);
    expect(JSON.stringify(res.history)).toBe(JSON.stringify(h));
  });

  it("swaps images the model has answered for a note at a fold, and keeps the unseen one", () => {
    const res = compactHistory("s", history(), {
      highWaterTokens: 20_000,
      lowWaterTokens: 10_000,
      keepRecentMessages: 5,
    });
    expect(res.compacted).toBe(true);
    const text = JSON.stringify(res.history);
    expect(text).not.toContain(PNG_A);
    expect(text).toContain(`[inspected image: ${imageRelativePath("image/png", sha(PNG_A))}]`);
    const last = res.history.at(-1);
    expect(last?.role === "user" && last.blocks.at(-1)).toEqual(image(PNG_B));
  });
});
