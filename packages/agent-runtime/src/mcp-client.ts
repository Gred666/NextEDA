import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import type { ToolSpec } from "./models/types.js";

export interface McpServerCommand {
  command: string;
  args: string[];
  cwd?: string;
  env?: Record<string, string>;
}

export interface HostToolResult {
  isError: boolean;
  text: string;
  structuredContent?: Record<string, unknown>;
}

export interface HostResourceRef {
  uri: string;
  name: string;
  mimeType?: string;
}

export interface HostMcpGateway {
  listTools(): Promise<ToolSpec[]>;
  callTool(name: string, args: Record<string, unknown>): Promise<HostToolResult>;
  listResources(): Promise<HostResourceRef[]>;
  readResource(uri: string): Promise<string>;
  close(): Promise<void>;
}

export class StdioMcpClient implements HostMcpGateway {
  private readonly client: Client;
  private readonly transport: StdioClientTransport;

  private constructor(client: Client, transport: StdioClientTransport) {
    this.client = client;
    this.transport = transport;
  }

  static async connect(
    server: McpServerCommand,
    clientInfo = { name: "nexteda-agent-runtime", version: "0.1.0" },
  ): Promise<StdioMcpClient> {
    const transport = new StdioClientTransport({
      command: server.command,
      args: server.args,
      cwd: server.cwd,
      env: server.env,
    });
    const client = new Client(clientInfo);
    await client.connect(transport);
    return new StdioMcpClient(client, transport);
  }

  static buildHostCommand(options: {
    hostBinary: string;
    projectDir: string;
    pluginsDir?: string;
    readonly?: boolean;
  }): McpServerCommand {
    const args = ["mcp", "--project", options.projectDir];
    if (options.pluginsDir) {
      args.push("--plugins", options.pluginsDir);
    }
    if (options.readonly) {
      args.push("--readonly");
    }
    return { command: options.hostBinary, args };
  }

  async listTools(): Promise<ToolSpec[]> {
    const result = await this.client.listTools();
    return result.tools.map((tool) => {
      const ann = tool.annotations;
      const annotations = ann
        ? {
            ...(typeof ann.readOnlyHint === "boolean" ? { readOnlyHint: ann.readOnlyHint } : {}),
            ...(typeof ann.destructiveHint === "boolean" ? { destructiveHint: ann.destructiveHint } : {}),
            ...(typeof ann.idempotentHint === "boolean" ? { idempotentHint: ann.idempotentHint } : {}),
            ...(typeof ann.openWorldHint === "boolean" ? { openWorldHint: ann.openWorldHint } : {}),
          }
        : undefined;
      return {
        name: tool.name,
        description: tool.description ?? "",
        input_schema: (tool.inputSchema ?? { type: "object", properties: {} }) as Record<string, unknown>,
        ...(annotations && Object.keys(annotations).length > 0 ? { annotations } : {}),
      };
    });
  }

  async callTool(name: string, args: Record<string, unknown>): Promise<HostToolResult> {
    const result = await this.client.callTool({ name, arguments: args });
    const content = Array.isArray(result.content) ? result.content : [];
    const text = content
      .filter((item): item is { type: "text"; text: string } => {
        return typeof item === "object" && item !== null && item.type === "text";
      })
      .map((item) => item.text)
      .join("\n");
    const structured =
      result.structuredContent &&
      typeof result.structuredContent === "object" &&
      !Array.isArray(result.structuredContent)
        ? (result.structuredContent as Record<string, unknown>)
        : undefined;
    return {
      isError: result.isError === true,
      text,
      structuredContent: structured,
    };
  }

  async listResources(): Promise<HostResourceRef[]> {
    const result = await this.client.listResources();
    return result.resources.map((r) => ({
      uri: r.uri,
      name: r.name,
      mimeType: r.mimeType,
    }));
  }

  async readResource(uri: string): Promise<string> {
    const result = await this.client.readResource({ uri });
    const first = result.contents[0];
    if (!first || !("text" in first) || typeof first.text !== "string") {
      throw new Error(`Resource ${uri} did not return text content`);
    }
    return first.text;
  }

  async close(): Promise<void> {
    await this.transport.close();
  }
}
