import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import { describe, expect, it, vi } from "vitest";
import { authorizePlugin } from "./authorize";

const hostSaying = (answer: () => Promise<HostToolResult>) =>
  ({ callTool: vi.fn(answer), listTools: async () => [] }) as unknown as HostMcpGateway;
const says = (text: string, isError: boolean) => async () => ({ text, isError });

describe("授权插件", () => {
  it("同意了、用户不同意都不算失败；没做成的给原因，太长截断", async () => {
    expect(await authorizePlugin(hostSaying(says("ok", false)), "a.b")).toBeUndefined();
    const declined = says("the user did not approve the tools of a.b", true);
    expect(await authorizePlugin(hostSaying(declined), "a.b")).toBeUndefined();
    expect(await authorizePlugin(hostSaying(says("disk full", true)), "a.b")).toBe("disk full");
    expect(await authorizePlugin(hostSaying(says(" ", true)), "a.b")).toBe("没有说明原因");
    const gone = hostSaying(async () => {
      throw new Error("x".repeat(400));
    });
    expect(await authorizePlugin(gone, "a.b")).toBe(`${"x".repeat(300)}…`);
  });

  it("等得到用户在卡上回答", async () => {
    const host = hostSaying(says("ok", false));
    await authorizePlugin(host, "a.b");
    const [name, args, options] = vi.mocked(host.callTool).mock.calls[0] ?? [];
    expect([name, args]).toEqual(["plugins_verify_tool_pins", { pluginId: "a.b" }]);
    expect(options?.timeoutMs).toBeGreaterThan(10 * 60_000);
  });
});
