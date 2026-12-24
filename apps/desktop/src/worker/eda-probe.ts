// 嘉立创专业版有没有装、版本认不认识（#259 的首次使用指引）。
//
// 不另写一套探测：问宿主的 `plugins_list`（插件在不在、进程起没起来），再调官方嘉立创插件现成的 `jlceda_probe`，
// 把它的结果翻成界面上的几种状态。插件的工具要先经人授权（宿主 `plugins_verify_tool_pins`）才会出现在工具列表里，
// 没授权就不调、直接说「要授权」，不会去碰嘉立创。`jlceda_probe` 会在第一次启动编辑器的服务（实测 15 s，新版本首次要比对接口，
// 最长可到约 65 s），所以超时给得长，并且只在有人需要时检查：Worker 就绪后一次、人点「重新检查」、授权通过后。
import type { HostToolResult } from "@nexteda/agent-runtime";
import type { EdaStatus } from "../shared/agent-protocol";

export const EDA_PLUGIN_ID = "nexteda.eda-jlceda";
const EDA_TOOL_PREFIX = "nexteda_eda_jlceda__";
/** 宿主给插件工具加的前缀是插件 id 的下划线写法 */
export const PROBE_TOOL = "nexteda_eda_jlceda__jlceda_probe";
export const PINS_TOOL = "plugins_verify_tool_pins";
/** `jlceda_probe` 的最长等待：首次比对约 65 s（docs/嘉立创CLI适配器.md 的实测），再留余量 */
export const PROBE_TIMEOUT_MS = 180_000;
/** 授权要等人在卡上回答，宿主自己最多等 10 分钟 */
export const AUTHORIZE_TIMEOUT_MS = 15 * 60_000;
/** 插件刚起来还没报工具时，最多等这么久 */
const STARTUP_WAIT_MS = 10_000;
const MAX_MESSAGE_CHARS = 300;

export interface EdaHost {
  listTools(): Promise<{ name: string }[]>;
  callTool(
    name: string,
    args: Record<string, unknown>,
    options?: { signal?: AbortSignal; timeoutMs?: number },
  ): Promise<HostToolResult>;
}

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const clip = (text: string) =>
  text.length > MAX_MESSAGE_CHARS ? `${text.slice(0, MAX_MESSAGE_CHARS)}…` : text;

function payloadOf(result: HostToolResult): Json {
  if (isObject(result.structuredContent)) return result.structuredContent;
  try {
    const parsed: unknown = JSON.parse(result.text);
    return isObject(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

/**
 * `jlceda_probe` 的结果变状态。出错时插件给的是 `{ status: "failed", message }`，没有错误码，
 * 只能按它的原话归类（`plugins/eda-jlceda/src/process.rs` 的 `discover`、`finish_connect`）；
 * 认不出来的归到「检查没成功」并带原话，不猜。
 */
export function classifyProbe(result: HostToolResult): EdaStatus {
  const payload = payloadOf(result);
  if (!result.isError) {
    const compat = isObject(payload.compatibility) ? payload.compatibility : {};
    const build =
      typeof payload.build === "string"
        ? payload.build
        : typeof compat.build === "string"
          ? compat.build
          : "";
    if (compat.status === "exact_match" || compat.status === "compatible_with_warning") {
      return { state: "ready", build, warning: compat.status === "compatible_with_warning" };
    }
    return { state: "failed", message: "嘉立创插件的检查结果看不懂（没有兼容性结论）" };
  }
  const raw = typeof payload.message === "string" ? payload.message : result.text;
  const message = clip(raw.trim() || "没有说明原因");
  if (/found 0 official CLI candidates/.test(raw)) return { state: "not_installed" };
  if (/older than reviewed baseline|new major version|breaking API drift/.test(raw)) {
    const build = /\bCLI (\d+\.\d+\.\d+[\w.-]*)/.exec(raw)?.[1];
    return { state: "unsupported", ...(build ? { build } : {}), message };
  }
  return { state: "failed", message };
}

/** 让宿主给插件授权。没做成返回原因；用户不同意（或把卡关掉）是他的决定，不算失败 */
export async function authorizePlugin(host: EdaHost, pluginId: string): Promise<string | undefined> {
  try {
    const result = await host.callTool(PINS_TOOL, { pluginId }, { timeoutMs: AUTHORIZE_TIMEOUT_MS });
    if (!result.isError || /the user did not approve/.test(result.text)) return;
    return clip(result.text.trim() || "没有说明原因");
  } catch (err) {
    return clip(err instanceof Error ? err.message : String(err));
  }
}

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

export class EdaProbe {
  private status: EdaStatus = { state: "idle" };
  private running: Promise<void> | undefined;
  private authorizing = false;

  constructor(
    private readonly host: EdaHost,
    private readonly publish: (status: EdaStatus) => void,
    private readonly options: { startupWaitMs?: number; startupPollMs?: number } = {},
  ) {}

  latest(): EdaStatus {
    return this.status;
  }

  private set(status: EdaStatus): void {
    this.status = status;
    this.publish(status);
  }

  /** 检查一次；检查中又来的请求并进同一次 */
  check(): Promise<void> {
    this.running ??= this.run().finally(() => {
      this.running = undefined;
    });
    return this.running;
  }

  /** 情况变了（授权过、插件报错）：正在查的那一次可能读的是旧情况，等它结束再查一次 */
  private async recheck(): Promise<void> {
    await this.running;
    await this.check();
  }

  /**
   * 助手自己发的调用经过这里：它在对话里要授权时提示跟着换；授权完（同意、拒绝、没做成）重新查；
   * 原来就绪、嘉立创插件的调用却出错了，也重新查（撤销授权、插件换了版本、进程退出都走这条）。
   */
  wrap<T extends EdaHost>(host: T, pinned?: () => void): T {
    return new Proxy(host, {
      get: (target, prop) => {
        const value = Reflect.get(target, prop, target) as unknown;
        if (prop !== "callTool")
          return typeof value === "function" ? (value as (...a: unknown[]) => unknown).bind(target) : value;
        return async (...args: Parameters<EdaHost["callTool"]>) => {
          const [name, input] = args;
          if (name !== PINS_TOOL) {
            const result = await target.callTool(...args);
            if (result.isError && name.startsWith(EDA_TOOL_PREFIX) && this.status.state === "ready")
              void this.recheck();
            return result;
          }
          const ours = input.pluginId === EDA_PLUGIN_ID && !this.authorizing;
          if (ours) {
            this.authorizing = true;
            this.set({ state: "authorizing" });
          }
          try {
            return await target.callTool(...args);
          } finally {
            if (ours) this.authorizing = false;
            pinned?.();
            void this.recheck();
          }
        };
      },
    });
  }

  private async run(): Promise<void> {
    if (this.authorizing) return; // 授权卡还开着：别的检查没有意义，授权结束后会再查
    this.set({ state: "checking" });
    try {
      const plugin = await this.waitForPlugin();
      if (!plugin) return this.set({ state: "plugin_missing" });
      const process = isObject(plugin.process) ? plugin.process : {};
      if (process.state === "failed" || process.state === "exited") {
        const reason = typeof process.reason === "string" ? process.reason : "";
        return this.set({ state: "failed", message: clip(`嘉立创插件没有运行：${reason || process.state}`) });
      }
      const tools = await this.host.listTools();
      if (!tools.some((t) => t.name === PROBE_TOOL)) return this.set({ state: "needs_authorization" });
      this.set(classifyProbe(await this.host.callTool(PROBE_TOOL, {}, { timeoutMs: PROBE_TIMEOUT_MS })));
    } catch (err) {
      this.set({ state: "failed", message: clip(err instanceof Error ? err.message : String(err)) });
    }
  }

  /** 插件刚起来时进程状态是 starting，等它起来（最多一会儿）；没有这个插件返回 undefined */
  private async waitForPlugin(): Promise<Json | undefined> {
    const deadline = Date.now() + (this.options.startupWaitMs ?? STARTUP_WAIT_MS);
    for (;;) {
      const result = await this.host.callTool("plugins_list", {});
      if (result.isError) throw new Error(result.text);
      const list = payloadOf(result).plugins;
      const plugin = Array.isArray(list)
        ? list.filter(isObject).find((p) => p.id === EDA_PLUGIN_ID)
        : undefined;
      const state = isObject(plugin?.process) ? plugin.process.state : undefined;
      if (!plugin || state !== "starting" || Date.now() >= deadline) return plugin;
      await sleep(this.options.startupPollMs ?? 250);
    }
  }

  /**
   * 让宿主把插件的工具描述给人看：同意了工具才进列表。宿主自己经确认请求发卡（决策卡），
   * 这里只等结果；结束后不管同意与否都重新检查，状态以检查为准。
   */
  async authorize(pluginId: string): Promise<string | undefined> {
    if (this.authorizing) return;
    this.authorizing = true;
    this.set({ state: "authorizing" });
    let failure: string | undefined;
    try {
      failure = await authorizePlugin(this.host, pluginId);
    } finally {
      this.authorizing = false;
    }
    await this.check();
    return failure;
  }
}
