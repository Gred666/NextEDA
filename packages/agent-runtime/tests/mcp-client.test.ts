import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { describe, expect, it, vi } from "vitest";
import { type HostConfirmationRequest, StdioMcpClient } from "../src/mcp-client.js";
import { type DecisionCardRequest, PolicyEngine } from "../src/policy.js";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const PKG_ROOT = path.resolve(HERE, "..");

function sdkUrl(rel: string): string {
  return pathToFileURL(path.join(PKG_ROOT, "node_modules/@modelcontextprotocol/sdk", rel)).href;
}

describe("StdioMcpClient.buildHostCommand", () => {
  it("tells the host the data folder it is given, and never picks one up on its own", () => {
    vi.stubEnv("NEXTEDA_DATA_DIR", "D:/from-the-environment");
    for (const name of [
      "http_proxy",
      "https_proxy",
      "HTTPS_PROXY",
      "all_proxy",
      "ALL_PROXY",
      "no_proxy",
      "NO_PROXY",
    ])
      vi.stubEnv(name, "");
    try {
      const host = { hostBinary: "nexteda-host", projectDir: "D:/board" };
      expect(StdioMcpClient.buildHostCommand({ ...host, dataDir: "D:/data" }).env).toEqual({
        NEXTEDA_DATA_DIR: "D:/data",
      });
      expect(StdioMcpClient.buildHostCommand(host).env).toEqual({});
      // Downloads go through the proxy this computer is set to, and nothing else is passed on.
      vi.stubEnv("HTTPS_PROXY", "http://127.0.0.1:7890");
      // Windows reads the same variable under either name.
      const env = Object.entries(StdioMcpClient.buildHostCommand(host).env ?? {});
      expect(new Set(env.map(([name, value]) => `${name.toUpperCase()}=${value}`))).toEqual(
        new Set(["HTTPS_PROXY=http://127.0.0.1:7890"]),
      );
    } finally {
      vi.unstubAllEnvs();
    }
  });
});

describe("StdioMcpClient real stdio subprocess integration", () => {
  it("lists tools, invokes structured tool calls, reads resources, and shuts down cleanly", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-test-"));
    const serverScript = path.join(dir, "mock-mcp-server.mjs");

    // Minimal real MCP stdio server using the official SDK so StdioMcpClient is verified over real OS pipes.
    writeFileSync(
      serverScript,
      `
import { Server } from ${JSON.stringify(sdkUrl("dist/esm/server/index.js"))};
import { StdioServerTransport } from ${JSON.stringify(sdkUrl("dist/esm/server/stdio.js"))};
import {
  CallToolRequestSchema,
  ListResourcesRequestSchema,
  ListToolsRequestSchema,
  ReadResourceRequestSchema,
} from ${JSON.stringify(sdkUrl("dist/esm/types.js"))};

const server = new Server(
  { name: "test-host-mcp", version: "0.1.0" },
  { capabilities: { tools: {}, resources: {} } },
);

server.setRequestHandler(ListToolsRequestSchema, async () => ({
  tools: [
    {
      name: "workspace_status",
      description: "Return workspace status",
      inputSchema: { type: "object", properties: {} },
      annotations: { title: "看状态", readOnlyHint: true, destructiveHint: false, openWorldHint: false },
    },
  ],
}));

server.setRequestHandler(CallToolRequestSchema, async (req) => {
  if (req.params.name === "workspace_status") {
    return {
      content: [
        { type: "text", text: '{"mode":"readonly"}' },
        { type: "resource_link", uri: "nexteda://run/p/r1/before/a.png", name: "before/a.png", mimeType: "image/png" },
        { type: "resource_link", uri: "nexteda://run/p/r1/", name: "run-index.json" },
      ],
      structuredContent: { mode: "readonly", fileCount: 3 },
      isError: false,
    };
  }
  if (req.params.name === "slow") {
    await new Promise((resolve) => setTimeout(resolve, 1200));
    return { content: [{ type: "text", text: "late" }], isError: false };
  }
  return { content: [{ type: "text", text: "unknown tool" }], isError: true };
});

server.setRequestHandler(ListResourcesRequestSchema, async () => ({
  resources: [{ uri: "nexteda://workspace/project.md", name: "project.md", mimeType: "text/markdown" }],
}));

server.setRequestHandler(ReadResourceRequestSchema, async (req) => ({
  contents: req.params.uri.endsWith(".png")
    ? [{ uri: req.params.uri, mimeType: "image/png", blob: "iVBORw==" }]
    : [{ uri: req.params.uri, mimeType: "text/markdown", text: "# SHT40 Demo" }],
}));

const transport = new StdioServerTransport();
await server.connect(transport);
`,
      "utf8",
    );

    const client = await StdioMcpClient.connect({
      command: process.execPath,
      args: [serverScript],
    });
    try {
      const tools = await client.listTools();
      expect(tools.map((t) => t.name)).toEqual(["workspace_status"]);
      expect(tools[0]?.annotations).toEqual({
        title: "看状态",
        readOnlyHint: true,
        destructiveHint: false,
        openWorldHint: false,
      });

      const res = await client.callTool("workspace_status", {});
      expect(res.isError).toBe(false);
      expect(res.structuredContent).toEqual({ mode: "readonly", fileCount: 3 });
      expect(res.text).toBe('{"mode":"readonly"}');
      // resource_link 块（宿主把插件写在运行目录里的文件这样链回来）不进文字，单独给
      expect(res.resourceLinks).toEqual([
        { uri: "nexteda://run/p/r1/before/a.png", name: "before/a.png", mimeType: "image/png" },
        { uri: "nexteda://run/p/r1/", name: "run-index.json" },
      ]);

      // 慢调用：调用方给的 timeoutMs 生效（不给时按宿主自己的上限放宽，嘉立创冷启动超过 SDK 的 60 秒）
      const started = Date.now();
      await expect(client.callTool("slow", {}, { timeoutMs: 300 })).rejects.toThrow(/timed out/i);
      expect(Date.now() - started).toBeLessThan(1000);

      // 没给 timeoutMs 时用客户端的上限，没确认的工具也一样
      const patient = await StdioMcpClient.connect(
        { command: process.execPath, args: [serverScript] },
        undefined,
        { confirmationTimeoutMs: 300 },
      );
      try {
        await expect(patient.callTool("slow", {})).rejects.toThrow(/timed out/i);
      } finally {
        await patient.close();
      }

      const resources = await client.listResources();
      expect(resources[0]?.uri).toBe("nexteda://workspace/project.md");

      const content = await client.readResource("nexteda://workspace/project.md");
      expect(content).toBe("# SHT40 Demo");
      expect(await client.readResourceContents("nexteda://workspace/project.md")).toEqual({
        text: "# SHT40 Demo",
        mimeType: "text/markdown",
      });
      // 二进制资源（PNG）读不成文字，readResource 报错，readResourceContents 给 base64
      await expect(client.readResource("nexteda://run/p/r1/before/a.png")).rejects.toThrow("text content");
      expect(await client.readResourceContents("nexteda://run/p/r1/before/a.png")).toEqual({
        blob: "iVBORw==",
        mimeType: "image/png",
      });
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
    // Starts a real Node process while the other test files keep the machine busy: 5 s was not enough.
  }, 30_000);
});

/**
 * A stand-in for nexteda-host's confirmed tools, built on the official SDK server: the tool asks
 * the person through `elicitation/create` and reports whether its own call was cancelled.
 */
function writeConfirmingServer(dir: string): string {
  const serverScript = path.join(dir, "confirming-server.mjs");
  writeFileSync(
    serverScript,
    `
import { Server } from ${JSON.stringify(sdkUrl("dist/esm/server/index.js"))};
import { StdioServerTransport } from ${JSON.stringify(sdkUrl("dist/esm/server/stdio.js"))};
import { CallToolRequestSchema, ListToolsRequestSchema } from ${JSON.stringify(sdkUrl("dist/esm/types.js"))};

const server = new Server({ name: "confirming-host", version: "0.1.0" }, { capabilities: { tools: {} } });
let lastCallCancelled = null;

server.setRequestHandler(ListToolsRequestSchema, async () => ({
  tools: [
    {
      name: "workspace_promote_workcopy",
      description: "promote",
      inputSchema: { type: "object", properties: {} },
      annotations: { destructiveHint: true },
      _meta: { "io.nexteda/humanConfirmation": "elicitation", "io.nexteda/reviewFirst": true },
    },
    { name: "last_call_cancelled", description: "probe", inputSchema: { type: "object", properties: {} } },
  ],
}));

server.setRequestHandler(CallToolRequestSchema, async (req, extra) => {
  if (req.params.name === "last_call_cancelled") {
    return { content: [{ type: "text", text: String(lastCallCancelled) }] };
  }
  if (!server.getClientCapabilities()?.elicitation) {
    return { content: [{ type: "text", text: "not written: no elicitation capability" }], isError: true };
  }
  lastCallCancelled = null;
  extra.signal.addEventListener("abort", () => { lastCallCancelled = true; });
  // withdrawAfterMs: the host gives up on the question itself (its review window ran out).
  const withdrawAfterMs = req.params.arguments?.withdrawAfterMs;
  const withdraw = new AbortController();
  if (typeof withdrawAfterMs === "number") setTimeout(() => withdraw.abort(), withdrawAfterMs);
  let answer;
  try {
    answer = await server.elicitInput(
      {
        message: "NextEDA 宿主请求确认：修改 hardware/a.txt",
        requestedSchema: { type: "object", properties: { approve: { type: "boolean" } }, required: ["approve"] },
        _meta: { "io.nexteda/tool": "workspace_promote_workcopy", ...req.params.arguments?.meta },
      },
      { signal: withdraw.signal },
    );
  } catch {
    return { content: [{ type: "text", text: "not written: the question was withdrawn" }], isError: true };
  }
  if (lastCallCancelled === null) lastCallCancelled = false;
  const ok = answer.action === "accept" && answer.content?.approve === true;
  return { content: [{ type: "text", text: ok ? "written" : "not written" }], isError: !ok };
});

await server.connect(new StdioServerTransport());
`,
    "utf8",
  );
  return serverScript;
}

// Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
describe("StdioMcpClient host confirmations (MCP elicitation)", { timeout: 30_000 }, () => {
  it("routes the host's own confirmation text to the decision card and answers only the form", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-confirm-"));
    const cards: DecisionCardRequest[] = [];
    let approve = true;
    const policy = new PolicyEngine({
      approvalHandler: async (card) => {
        cards.push(card);
        return { approved: approve };
      },
    });
    const client = await StdioMcpClient.connect(
      { command: process.execPath, args: [writeConfirmingServer(dir)] },
      undefined,
      { onConfirmationRequest: (request) => policy.confirmHostRequest(request) },
    );
    try {
      await client.listTools();
      expect(client.hostConfirmsCall("workspace_promote_workcopy")).toBe(true);
      expect(client.hostConfirmsCall("last_call_cancelled")).toBe(false);
      expect(client.wantsReviewFirst("workspace_promote_workcopy")).toBe(true);
      expect(client.wantsReviewFirst("last_call_cancelled")).toBe(false);

      const written = await client.callTool("workspace_promote_workcopy", {});
      expect(written).toMatchObject({ isError: false, text: "written" });
      expect(cards).toEqual([
        {
          category: "native_eda_write",
          action: "workspace_promote_workcopy",
          summary: "NextEDA 宿主请求确认：修改 hardware/a.txt",
        },
      ]);

      // Structured card fields reach the handler as they were sent.
      const seen: unknown[] = [];
      const other = await StdioMcpClient.connect(
        { command: process.execPath, args: [writeConfirmingServer(dir)] },
        undefined,
        { onConfirmationRequest: async (request) => seen.push(request.card) > 0 },
      );
      const fields = { kind: "measurement", items: [{ reading: "3.29 V" }] };
      await other.callTool("workspace_promote_workcopy", { meta: { "io.nexteda/card": fields } });
      await other.close();
      expect(seen).toEqual([fields]);

      approve = false;
      const declined = await client.callTool("workspace_promote_workcopy", {});
      expect(declined).toMatchObject({ isError: true, text: "not written" });
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("tells the handler when the host withdraws the question, and the policy passes it to the card", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-confirm-"));
    let cardSignal: AbortSignal | undefined;
    const policy = new PolicyEngine({
      approvalHandler: (_card, options) =>
        new Promise((resolve) => {
          cardSignal = options?.signal;
          options?.signal?.addEventListener("abort", () => resolve({ approved: false, reason: "withdrawn" }));
        }),
    });
    const client = await StdioMcpClient.connect(
      { command: process.execPath, args: [writeConfirmingServer(dir)] },
      undefined,
      { onConfirmationRequest: (request, context) => policy.confirmHostRequest(request, context) },
    );
    try {
      await client.listTools();
      // This is the server's first question, request id 0, which the SDK's own cancellation handler skips.
      const res = await client.callTool("workspace_promote_workcopy", { withdrawAfterMs: 150 });
      expect(res).toMatchObject({ isError: true, text: "not written: the question was withdrawn" });
      expect(cardSignal?.aborted).toBe(true);
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("aborts open questions when the connection closes", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-confirm-"));
    let seenSignal: AbortSignal | undefined;
    const client = await StdioMcpClient.connect(
      { command: process.execPath, args: [writeConfirmingServer(dir)] },
      undefined,
      {
        onConfirmationRequest: (_request, context) => {
          seenSignal = context.signal;
          return new Promise<boolean>(() => {});
        },
      },
    );
    try {
      await client.listTools();
      const pending = client.callTool("workspace_promote_workcopy", {}).catch(() => undefined);
      await vi.waitFor(() => expect(seenSignal).toBeDefined());
      expect(seenSignal?.aborted).toBe(false);
      await client.close();
      await vi.waitFor(() => expect(seenSignal?.aborted).toBe(true));
      await pending;
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("does not abort the signal while the question is still open", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-confirm-"));
    const aborted: boolean[] = [];
    const client = await StdioMcpClient.connect(
      { command: process.execPath, args: [writeConfirmingServer(dir)] },
      undefined,
      {
        onConfirmationRequest: async (_request, context) => {
          await new Promise((r) => setTimeout(r, 100));
          aborted.push(context.signal.aborted);
          return true;
        },
      },
    );
    try {
      await client.listTools();
      expect(await client.callTool("workspace_promote_workcopy", {})).toMatchObject({ text: "written" });
      expect(aborted).toEqual([false]);
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("does not declare elicitation without a handler, so the host fails closed", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-confirm-"));
    const client = await StdioMcpClient.connect({
      command: process.execPath,
      args: [writeConfirmingServer(dir)],
    });
    try {
      await client.listTools();
      // Nobody would answer the host, so the runtime's own card must stay in place.
      expect(client.hostConfirmsCall("workspace_promote_workcopy")).toBe(false);
      const res = await client.callTool("workspace_promote_workcopy", {});
      expect(res).toMatchObject({ isError: true, text: "not written: no elicitation capability" });
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("cancels the host call when the turn is aborted or the review outlasts the timeout", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-confirm-"));
    let release: (approved: boolean) => void = () => {};
    const seen: HostConfirmationRequest[] = [];
    const client = await StdioMcpClient.connect(
      { command: process.execPath, args: [writeConfirmingServer(dir)] },
      undefined,
      {
        onConfirmationRequest: (request) => {
          seen.push(request);
          return new Promise<boolean>((resolve) => {
            release = resolve;
          });
        },
        confirmationTimeoutMs: 300,
      },
    );
    try {
      await client.listTools();
      const controller = new AbortController();
      const aborted = client.callTool("workspace_promote_workcopy", {}, { signal: controller.signal });
      await vi.waitFor(() => expect(seen).toHaveLength(1));
      controller.abort();
      await expect(aborted).rejects.toThrow();
      release(true);
      await vi.waitFor(async () => {
        expect((await client.callTool("last_call_cancelled", {})).text).toBe("true");
      });

      // The person is slower than the configured review window: the SDK times out and cancels.
      const timedOut = client.callTool("workspace_promote_workcopy", {});
      await expect(timedOut).rejects.toThrow(/timed out/i);
      release(true);
      await vi.waitFor(async () => {
        expect((await client.callTool("last_call_cancelled", {})).text).toBe("true");
      });
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

/** A stand-in for the host's resource push: subscribers hear about `touch` calls. */
function writeSubscribingServer(dir: string): string {
  const serverScript = path.join(dir, "subscribing-server.mjs");
  writeFileSync(
    serverScript,
    `
import { Server } from ${JSON.stringify(sdkUrl("dist/esm/server/index.js"))};
import { StdioServerTransport } from ${JSON.stringify(sdkUrl("dist/esm/server/stdio.js"))};
import {
  CallToolRequestSchema,
  ListToolsRequestSchema,
  SubscribeRequestSchema,
  UnsubscribeRequestSchema,
} from ${JSON.stringify(sdkUrl("dist/esm/types.js"))};

const server = new Server(
  { name: "subscribing-host", version: "0.1.0" },
  { capabilities: { tools: { listChanged: true }, resources: { subscribe: true } } },
);
const subscribed = new Set();

server.setRequestHandler(SubscribeRequestSchema, async (req) => {
  if (req.params.uri.startsWith("nope://")) throw new Error("unknown resource");
  subscribed.add(req.params.uri);
  return {};
});
server.setRequestHandler(UnsubscribeRequestSchema, async (req) => {
  subscribed.delete(req.params.uri);
  return {};
});
server.setRequestHandler(ListToolsRequestSchema, async () => ({
  tools: [
    { name: "touch", description: "change a resource", inputSchema: { type: "object", properties: { uri: { type: "string" } } } },
    { name: "subscribed", description: "how many subscriptions", inputSchema: { type: "object", properties: {} } },
  ],
}));
server.setRequestHandler(CallToolRequestSchema, async (req) => {
  if (req.params.name === "subscribed") return { content: [{ type: "text", text: String(subscribed.size) }] };
  const uri = req.params.arguments.uri;
  if (uri === "tools") await server.sendToolListChanged();
  if (subscribed.has(uri)) await server.sendResourceUpdated({ uri });
  return { content: [{ type: "text", text: "touched" }] };
});

await server.connect(new StdioServerTransport());
`,
    "utf8",
  );
  return serverScript;
}

// Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
describe("StdioMcpClient resource subscriptions", { timeout: 30_000 }, () => {
  const URI = "nexteda://workspace/state";

  it("reports updates only for subscribed resources, and stops after unsubscribe", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-sub-"));
    const updates: string[] = [];
    const client = await StdioMcpClient.connect(
      { command: process.execPath, args: [writeSubscribingServer(dir)] },
      undefined,
      { onResourceUpdated: (uri) => updates.push(uri) },
    );
    try {
      await client.callTool("touch", { uri: URI });
      expect(updates).toEqual([]); // not subscribed yet

      await client.subscribeResource(URI);
      await client.callTool("touch", { uri: URI });
      await vi.waitFor(() => expect(updates).toEqual([URI]));
      await client.callTool("touch", { uri: "nexteda://workspace/other" });
      await client.callTool("touch", { uri: URI });
      await vi.waitFor(() => expect(updates).toEqual([URI, URI]));

      await client.unsubscribeResource(URI);
      expect((await client.callTool("subscribed", {})).text).toBe("0");
      await client.callTool("touch", { uri: URI });
      await new Promise((r) => setTimeout(r, 100));
      expect(updates).toEqual([URI, URI]);
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("says when the host's tools changed", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-sub-"));
    let changed = 0;
    const client = await StdioMcpClient.connect(
      { command: process.execPath, args: [writeSubscribingServer(dir)] },
      undefined,
      {
        onToolsChanged: () => {
          changed += 1;
        },
      },
    );
    try {
      await client.callTool("touch", { uri: "tools" });
      await vi.waitFor(() => expect(changed).toBe(1));
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("surfaces a refused subscription, and ignores pushes when nobody listens", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-mcp-sub-"));
    const client = await StdioMcpClient.connect({
      command: process.execPath,
      args: [writeSubscribingServer(dir)],
    });
    try {
      await expect(client.subscribeResource("nope://x")).rejects.toThrow(/unknown resource/);
      await client.subscribeResource(URI);
      expect((await client.callTool("touch", { uri: URI })).text).toBe("touched"); // push has no handler, no crash
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
