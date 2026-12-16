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
      annotations: { readOnlyHint: true, destructiveHint: false, openWorldHint: false },
    },
  ],
}));

server.setRequestHandler(CallToolRequestSchema, async (req) => {
  if (req.params.name === "workspace_status") {
    return {
      content: [{ type: "text", text: '{"mode":"readonly"}' }],
      structuredContent: { mode: "readonly", fileCount: 3 },
      isError: false,
    };
  }
  return { content: [{ type: "text", text: "unknown tool" }], isError: true };
});

server.setRequestHandler(ListResourcesRequestSchema, async () => ({
  resources: [{ uri: "nexteda://workspace/project.md", name: "project.md", mimeType: "text/markdown" }],
}));

server.setRequestHandler(ReadResourceRequestSchema, async (req) => ({
  contents: [{ uri: req.params.uri, mimeType: "text/markdown", text: "# SHT40 Demo" }],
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
        readOnlyHint: true,
        destructiveHint: false,
        openWorldHint: false,
      });

      const res = await client.callTool("workspace_status", {});
      expect(res.isError).toBe(false);
      expect(res.structuredContent).toEqual({ mode: "readonly", fileCount: 3 });

      const resources = await client.listResources();
      expect(resources[0]?.uri).toBe("nexteda://workspace/project.md");

      const content = await client.readResource("nexteda://workspace/project.md");
      expect(content).toBe("# SHT40 Demo");
    } finally {
      await client.close();
      rmSync(dir, { recursive: true, force: true });
    }
  });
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
      _meta: { "io.nexteda/humanConfirmation": "elicitation" },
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
  const answer = await server.elicitInput({
    message: "NextEDA 宿主请求确认：修改 hardware/a.txt",
    requestedSchema: { type: "object", properties: { approve: { type: "boolean" } }, required: ["approve"] },
    _meta: { "io.nexteda/tool": "workspace_promote_workcopy" },
  });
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

describe("StdioMcpClient host confirmations (MCP elicitation)", () => {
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

      const written = await client.callTool("workspace_promote_workcopy", {});
      expect(written).toMatchObject({ isError: false, text: "written" });
      expect(cards).toEqual([
        {
          category: "native_eda_write",
          action: "workspace_promote_workcopy",
          summary: "NextEDA 宿主请求确认：修改 hardware/a.txt",
        },
      ]);

      approve = false;
      const declined = await client.callTool("workspace_promote_workcopy", {});
      expect(declined).toMatchObject({ isError: true, text: "not written" });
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
