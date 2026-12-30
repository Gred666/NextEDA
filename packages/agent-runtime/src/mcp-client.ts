import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import {
  CancelledNotificationSchema,
  ElicitRequestSchema,
  type ElicitResult,
  ResourceUpdatedNotificationSchema,
  ToolListChangedNotificationSchema,
} from "@modelcontextprotocol/sdk/types.js";
import type { ToolSpec } from "./models/types.js";

/** Tool `_meta` key with which `nexteda-host` says it asks the human itself (MCP elicitation). */
export const HUMAN_CONFIRMATION_META_KEY = "io.nexteda/humanConfirmation";
/** Tool `_meta` key with which `nexteda-host` marks calls that should rest on a review of the project. */
export const REVIEW_FIRST_META_KEY = "io.nexteda/reviewFirst";
/** Elicitation `_meta` key naming the host tool being confirmed. */
export const CONFIRMED_TOOL_META_KEY = "io.nexteda/tool";
/** `_meta` key with the structured fields of a confirmation card, when the host sends them. */
export const CONFIRMATION_CARD_META_KEY = "io.nexteda/card";
/** The single boolean field of the host's confirmation form. */
const APPROVE_FIELD = "approve";
/**
 * Request timeout for host tool calls. The host bounds them itself: it waits up to 10 minutes for the
 * person on a confirmed call, and up to 10 minutes for a plugin's answer. The SDK default of 60 s cut
 * both short (a cold JLCEDA read takes longer than that).
 */
export const HOST_CONFIRMATION_TIMEOUT_MS = 15 * 60 * 1000;

/** A confirmation the host asks a person for; `message` is the host's rendering of the real diff. */
export interface HostConfirmationRequest {
  tool?: string;
  message: string;
  /** The host's card as fields (`io.nexteda/card`); `message` says the same as text. */
  card?: unknown;
}

export interface HostConfirmationContext {
  /**
   * Aborted when the host withdraws the question (its review window ran out, or the call that
   * asked was cancelled). Whatever is showing the request should close it: nobody is waiting.
   */
  signal: AbortSignal;
}

/** Shows the request to the person (never to the model) and resolves `true` only if they approve. */
export type HostConfirmationHandler = (
  request: HostConfirmationRequest,
  context: HostConfirmationContext,
) => Promise<boolean>;

export interface StdioMcpClientOptions {
  /** Declare the elicitation (form) capability and route host confirmations here. */
  onConfirmationRequest?: HostConfirmationHandler;
  /** Override {@link HOST_CONFIRMATION_TIMEOUT_MS}. */
  confirmationTimeoutMs?: number;
  /**
   * Called with the URI of a subscribed resource whenever the host reports it changed
   * (`notifications/resources/updated`). The notification carries no content; read the resource.
   */
  onResourceUpdated?: (uri: string) => void;
  /** Called when the host has other tools than before: a plugin came, went, or was allowed. */
  onToolsChanged?: () => void;
}

export interface HostCallOptions {
  signal?: AbortSignal;
  /** Request timeout in ms; default 15 min, above what the host itself allows. */
  timeoutMs?: number;
  /** The request's `_meta`: what the client states itself, never anything a model wrote. */
  meta?: Record<string, unknown>;
}

export interface McpServerCommand {
  command: string;
  args: string[];
  cwd?: string;
  env?: Record<string, string>;
}

/** A `resource_link` content block in a tool result (the host links the files a plugin wrote in its run directory). */
export interface HostResourceLink {
  uri: string;
  name?: string;
  mimeType?: string;
}

export interface HostToolResult {
  isError: boolean;
  text: string;
  structuredContent?: Record<string, unknown>;
  /** Present only when the result carried `resource_link` blocks. */
  resourceLinks?: HostResourceLink[];
  /** `image` content blocks, base64 as the host sent them. Present only when there were any. */
  images?: HostImage[];
  /** The result's `_meta`: what a plugin says to the client, not to the model. */
  meta?: Record<string, unknown>;
}

export interface HostImage {
  mimeType: string;
  /** Base64 of the image bytes. */
  data: string;
}

/** What `resources/read` returned for one URI: text or a base64 blob, with its MIME type. */
export interface HostResourceContents {
  text?: string;
  /** Base64 of the bytes, for binary resources such as PNG. */
  blob?: string;
  mimeType?: string;
}

export interface HostResourceRef {
  uri: string;
  name: string;
  mimeType?: string;
}

export interface HostMcpGateway {
  listTools(): Promise<ToolSpec[]>;
  callTool(name: string, args: Record<string, unknown>, options?: HostCallOptions): Promise<HostToolResult>;
  /**
   * True when the host will ask the person itself before this call takes effect, so an
   * approval card from the runtime would ask the same question twice.
   */
  hostConfirmsCall?(name: string): boolean;
  /**
   * True when there is no easy way back from the call, so an independent review of the project as it
   * stands should be on record first. The host says it of its own tools, a plugin of its own.
   */
  wantsReviewFirst?(name: string): boolean;
  listResources(): Promise<HostResourceRef[]>;
  readResource(uri: string): Promise<string>;
  /** Like `readResource`, but also returns binary (blob) contents and the MIME type. */
  readResourceContents?(uri: string): Promise<HostResourceContents>;
  /** Ask the host to report changes to `uri` (`resources/subscribe`); see `onResourceUpdated`. */
  subscribeResource?(uri: string): Promise<void>;
  unsubscribeResource?(uri: string): Promise<void>;
  close(): Promise<void>;
}

/**
 * What the host and the plugin manager get of our environment: the SDK passes on only a handful of
 * variables, and downloads follow the proxy this computer is set to.
 */
export function hostEnv(dataDir?: string): Record<string, string> {
  const proxies = [
    "http_proxy",
    "https_proxy",
    "HTTPS_PROXY",
    "all_proxy",
    "ALL_PROXY",
    "no_proxy",
    "NO_PROXY",
  ];
  const env = Object.fromEntries(
    proxies.flatMap((name) => (process.env[name] ? [[name, process.env[name]]] : [])),
  );
  return dataDir ? { ...env, NEXTEDA_DATA_DIR: dataDir } : env;
}

export class StdioMcpClient implements HostMcpGateway {
  private readonly client: Client;
  private readonly transport: StdioClientTransport;
  private readonly answersConfirmations: boolean;
  private readonly confirmationTimeoutMs: number;
  private readonly hostConfirmedTools = new Set<string>();
  private readonly reviewFirstTools = new Set<string>();

  private constructor(client: Client, transport: StdioClientTransport, options: StdioMcpClientOptions) {
    this.client = client;
    this.transport = transport;
    this.answersConfirmations = options.onConfirmationRequest !== undefined;
    this.confirmationTimeoutMs = options.confirmationTimeoutMs ?? HOST_CONFIRMATION_TIMEOUT_MS;
  }

  static async connect(
    server: McpServerCommand,
    clientInfo = { name: "nexteda-agent-runtime", version: "0.1.0" },
    options: StdioMcpClientOptions = {},
  ): Promise<StdioMcpClient> {
    const transport = new StdioClientTransport({
      command: server.command,
      args: server.args,
      cwd: server.cwd,
      env: server.env,
    });
    const onConfirmation = options.onConfirmationRequest;
    const client = new Client(
      clientInfo,
      onConfirmation ? { capabilities: { elicitation: { form: {} } } } : undefined,
    );
    if (onConfirmation) {
      // The SDK's own cancellation handler skips `requestId` 0 (`if (!requestId) return`), and the host's
      // first question of a session is id 0: its signal would never abort. Keep a signal per open
      // question that also reacts to id 0, and leave everything else to the SDK.
      const openQuestions = new Map<string | number, AbortController>();
      const sdkCancel = (client as unknown as { _oncancel?: (n: unknown) => void })._oncancel?.bind(client);
      client.setNotificationHandler(CancelledNotificationSchema, (notification) => {
        sdkCancel?.(notification);
        openQuestions
          .get(notification.params.requestId as string | number)
          ?.abort(notification.params.reason);
      });
      client.setRequestHandler(ElicitRequestSchema, async (request, extra): Promise<ElicitResult> => {
        const params = request.params;
        // Only the host's approve/decline form can be shown on a decision card; anything else
        // (URL mode, free-form fields) is declined rather than answered by the model.
        if (params.mode === "url" || !isConfirmationForm(params.requestedSchema)) {
          return { action: "decline" };
        }
        const tool = params._meta?.[CONFIRMED_TOOL_META_KEY];
        const card = params._meta?.[CONFIRMATION_CARD_META_KEY];
        const withdrawn = new AbortController();
        openQuestions.set(extra.requestId, withdrawn);
        const onSdkAbort = () => withdrawn.abort(extra.signal.reason);
        extra.signal.addEventListener("abort", onSdkAbort);
        let approved: boolean;
        try {
          approved = await onConfirmation(
            {
              ...(typeof tool === "string" ? { tool } : {}),
              message: params.message,
              ...(card !== undefined ? { card } : {}),
            },
            { signal: withdrawn.signal },
          );
        } finally {
          extra.signal.removeEventListener("abort", onSdkAbort);
          openQuestions.delete(extra.requestId);
        }
        return approved ? { action: "accept", content: { [APPROVE_FIELD]: true } } : { action: "decline" };
      });
    }
    const onResourceUpdated = options.onResourceUpdated;
    if (onResourceUpdated) {
      client.setNotificationHandler(ResourceUpdatedNotificationSchema, (notification) => {
        onResourceUpdated(notification.params.uri);
      });
    }
    const onToolsChanged = options.onToolsChanged;
    if (onToolsChanged)
      client.setNotificationHandler(ToolListChangedNotificationSchema, () => onToolsChanged());
    await client.connect(transport);
    return new StdioMcpClient(client, transport, options);
  }

  static buildHostCommand(options: {
    hostBinary: string;
    projectDir: string;
    pluginsDir?: string;
    readonly?: boolean;
    /** The user's data folder; the host's own default if left out. The SDK does not pass our environment on. */
    dataDir?: string;
  }): McpServerCommand {
    const args = ["mcp", "--project", options.projectDir];
    if (options.pluginsDir) {
      args.push("--plugins", options.pluginsDir);
    }
    if (options.readonly) {
      args.push("--readonly");
    }
    return { command: options.hostBinary, args, env: hostEnv(options.dataDir) };
  }

  async listTools(): Promise<ToolSpec[]> {
    const result = await this.client.listTools();
    return result.tools.map((tool) => {
      const ann = tool.annotations;
      const annotations = ann
        ? {
            ...(typeof ann.title === "string" ? { title: ann.title } : {}),
            ...(typeof ann.readOnlyHint === "boolean" ? { readOnlyHint: ann.readOnlyHint } : {}),
            ...(typeof ann.destructiveHint === "boolean" ? { destructiveHint: ann.destructiveHint } : {}),
            ...(typeof ann.idempotentHint === "boolean" ? { idempotentHint: ann.idempotentHint } : {}),
            ...(typeof ann.openWorldHint === "boolean" ? { openWorldHint: ann.openWorldHint } : {}),
          }
        : undefined;
      if (tool._meta?.[HUMAN_CONFIRMATION_META_KEY] === "elicitation") {
        this.hostConfirmedTools.add(tool.name);
      } else {
        this.hostConfirmedTools.delete(tool.name);
      }
      if (tool._meta?.[REVIEW_FIRST_META_KEY] === true) {
        this.reviewFirstTools.add(tool.name);
      } else {
        this.reviewFirstTools.delete(tool.name);
      }
      return {
        name: tool.name,
        description: tool.description ?? "",
        input_schema: (tool.inputSchema ?? { type: "object", properties: {} }) as Record<string, unknown>,
        ...(annotations && Object.keys(annotations).length > 0 ? { annotations } : {}),
      };
    });
  }

  wantsReviewFirst(name: string): boolean {
    return this.reviewFirstTools.has(name);
  }

  hostConfirmsCall(name: string): boolean {
    return this.answersConfirmations && this.hostConfirmedTools.has(name);
  }

  async callTool(
    name: string,
    args: Record<string, unknown>,
    options: HostCallOptions = {},
  ): Promise<HostToolResult> {
    const result = await this.client.callTool(
      { name, arguments: args, ...(options.meta ? { _meta: options.meta } : {}) },
      undefined,
      {
        signal: options.signal,
        timeout: options.timeoutMs ?? this.confirmationTimeoutMs,
      },
    );
    const content = Array.isArray(result.content) ? result.content : [];
    const text = content
      .filter((item): item is { type: "text"; text: string } => {
        return typeof item === "object" && item !== null && item.type === "text";
      })
      .map((item) => item.text)
      .join("\n");
    const resourceLinks = content.flatMap((item): HostResourceLink[] => {
      const link = item as { type?: unknown; uri?: unknown; name?: unknown; mimeType?: unknown };
      if (link.type !== "resource_link" || typeof link.uri !== "string") return [];
      return [
        {
          uri: link.uri,
          ...(typeof link.name === "string" ? { name: link.name } : {}),
          ...(typeof link.mimeType === "string" ? { mimeType: link.mimeType } : {}),
        },
      ];
    });
    const images = content.flatMap((item): HostImage[] => {
      const img = item as { type?: unknown; data?: unknown; mimeType?: unknown };
      if (img.type !== "image" || typeof img.data !== "string" || typeof img.mimeType !== "string") return [];
      return [{ mimeType: img.mimeType, data: img.data }];
    });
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
      ...(resourceLinks.length > 0 ? { resourceLinks } : {}),
      ...(images.length > 0 ? { images } : {}),
      ...(result._meta ? { meta: result._meta } : {}),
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

  async readResourceContents(uri: string): Promise<HostResourceContents> {
    const result = await this.client.readResource({ uri });
    const first = result.contents[0];
    if (!first) throw new Error(`Resource ${uri} returned no contents`);
    return {
      ...("text" in first && typeof first.text === "string" ? { text: first.text } : {}),
      ...("blob" in first && typeof first.blob === "string" ? { blob: first.blob } : {}),
      ...(typeof first.mimeType === "string" ? { mimeType: first.mimeType } : {}),
    };
  }

  async subscribeResource(uri: string): Promise<void> {
    await this.client.subscribeResource({ uri });
  }

  async unsubscribeResource(uri: string): Promise<void> {
    await this.client.unsubscribeResource({ uri });
  }

  async close(): Promise<void> {
    await this.transport.close();
  }
}

function isConfirmationForm(schema: unknown): boolean {
  if (typeof schema !== "object" || schema === null) return false;
  const properties = (schema as { properties?: Record<string, { type?: unknown }> }).properties;
  if (!properties) return false;
  const keys = Object.keys(properties);
  return keys.length === 1 && keys[0] === APPROVE_FIELD && properties[APPROVE_FIELD]?.type === "boolean";
}
