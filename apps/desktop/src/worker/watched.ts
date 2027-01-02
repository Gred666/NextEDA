import type { HostMcpGateway } from "@nexteda/agent-runtime";

type CallTool = HostMcpGateway["callTool"];

/** 同一个宿主连接，只是助手的工具调用先经过 `call`：界面上的图和表从这里认出来 */
export function watched<T extends HostMcpGateway>(
  host: T,
  call: (next: CallTool, ...args: Parameters<CallTool>) => ReturnType<CallTool>,
): T {
  return new Proxy(host, {
    get: (target, prop) => {
      const value = Reflect.get(target, prop, target) as unknown;
      if (prop === "callTool")
        return (...args: Parameters<CallTool>) => call((...next) => target.callTool(...next), ...args);
      return typeof value === "function" ? (value as (...a: unknown[]) => unknown).bind(target) : value;
    },
  });
}
