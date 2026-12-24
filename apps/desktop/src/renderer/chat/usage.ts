/** 本次打开应用后的用量。没发过请求、厂商没给的数一律是 undefined：界面写「未知」，不当 0 */
export interface Usage {
  input: number;
  output: number;
  /** 缓存读，和给了缓存读数的那些请求的输入：命中率只在这些请求里算 */
  cacheRead: number;
  cacheBase: number;
  /** 主对话最近一次请求的输入加输出：上下文现在用了多少 */
  context: number | undefined;
}

export interface UsageEvent {
  inputTokens: number;
  outputTokens: number;
  cacheReadTokens?: number;
  subagent?: true;
}

export function addUsage(usage: Usage | undefined, e: UsageEvent): Usage {
  const was = usage ?? { input: 0, output: 0, cacheRead: 0, cacheBase: 0, context: undefined };
  const cached = e.cacheReadTokens !== undefined;
  return {
    input: was.input + e.inputTokens,
    output: was.output + e.outputTokens,
    cacheRead: was.cacheRead + (e.cacheReadTokens ?? 0),
    cacheBase: was.cacheBase + (cached ? e.inputTokens : 0),
    context: e.subagent ? was.context : e.inputTokens + e.outputTokens,
  };
}

/** 950、86.2K、1M：三位有效数字以内 */
export function tokens(n: number): string {
  if (n < 1000) return String(n);
  const [value, unit] = n < 999_950 ? [n / 1000, "K"] : [n / 1_000_000, "M"];
  return `${value >= 100 ? Math.round(value) : Math.round(value * 10) / 10}${unit}`;
}
