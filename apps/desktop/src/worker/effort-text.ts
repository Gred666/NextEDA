// 思考强度对不上模型时说给用户的话。纯函数。
import type { ReasoningEffort } from "@nexteda/agent-runtime";

const NAMES: Record<ReasoningEffort, string> = {
  none: "关闭",
  minimal: "极低",
  low: "低",
  medium: "中",
  high: "高",
  xhigh: "超高",
  max: "最高",
};

export const effortNames = (levels: readonly ReasoningEffort[]) => levels.map((l) => NAMES[l]).join("、");

/** 实际发出去的和选的不一样时的一句话；`sent` 没有就是没发，用模型默认的 */
export function effortNotice(model: string, requested: ReasoningEffort, sent?: ReasoningEffort): string {
  return sent
    ? `${model} 的思考强度「${NAMES[requested]}」按厂商说明等同「${NAMES[sent]}」，实际发的是「${NAMES[sent]}」。`
    : `没有把思考强度「${NAMES[requested]}」发给 ${model}：这个连接或这个模型不接受，用的是它的默认档。`;
}
