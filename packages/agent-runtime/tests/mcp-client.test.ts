import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { describe, expect, it } from "vitest";
import { StdioMcpClient } from "../src/mcp-client.js";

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
