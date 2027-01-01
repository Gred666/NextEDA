// 授权插件的工具：宿主把工具说明给人看，同意了才进工具列表（`plugins_verify_tool_pins`）。
import type { HostMcpGateway } from "@nexteda/agent-runtime";

const PINS_TOOL = "plugins_verify_tool_pins";
/** 授权要等人在卡上回答，宿主自己最多等 10 分钟 */
const TIMEOUT_MS = 15 * 60_000;
const MAX_MESSAGE_CHARS = 300;

const clip = (text: string) =>
  text.length > MAX_MESSAGE_CHARS ? `${text.slice(0, MAX_MESSAGE_CHARS)}…` : text;

/** 没做成返回原因；用户不同意（或把卡关掉）是他的决定，不算失败 */
export async function authorizePlugin(
  host: Pick<HostMcpGateway, "callTool">,
  pluginId: string,
): Promise<string | undefined> {
  try {
    const result = await host.callTool(PINS_TOOL, { pluginId }, { timeoutMs: TIMEOUT_MS });
    if (!result.isError || /the user did not approve/.test(result.text)) return;
    return clip(result.text.trim() || "没有说明原因");
  } catch (err) {
    return clip(err instanceof Error ? err.message : String(err));
  }
}
