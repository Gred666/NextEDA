// 首页「最近的项目」用到的纯函数：状态怎么从对话里看出来、状态和时间怎么写。
import type { RecentStatus } from "../../shared/project";
import type { ChatState } from "../chat/chat-state";
import { askingStep } from "../flow/words";

export const STATUS_TEXT: Record<RecentStatus, string> = {
  new: "还没聊过",
  working: "上次没做完",
  waiting: "停在等你决定",
  answered: "聊过，没有等你的事",
  failed: "上次出错了",
  stopped: "上次停下了",
};

/** 现在这段对话处于什么状态；还没聊过返回 null（不覆盖记着的状态） */
export function chatStatus(state: ChatState): RecentStatus | null {
  const agents = state.items.filter((i) => i.kind === "agent");
  if (agents.some((i) => i.parts.some((p) => p.type === "decision" && p.state === "pending"))) {
    return "waiting";
  }
  if (askingStep(state.workflows)) return "waiting";
  if (state.activeTurnId !== null || state.workflows?.busy) return "working";
  const last = agents.at(-1);
  if (!last) return null;
  return last.status === "failed" ? "failed" : last.status === "aborted" ? "stopped" : "answered";
}

/** 今天写钟点，昨天写「昨天」，再早写日期，跨年带年份 */
export function whenText(at: number, now: number): string {
  const then = new Date(at);
  const today = new Date(now);
  const yesterday = new Date(today.getFullYear(), today.getMonth(), today.getDate() - 1);
  const sameDay = (a: Date, b: Date) => a.toDateString() === b.toDateString();
  const clock = `${String(then.getHours()).padStart(2, "0")}:${String(then.getMinutes()).padStart(2, "0")}`;
  if (sameDay(then, today)) return `今天 ${clock}`;
  if (sameDay(then, yesterday)) return "昨天";
  const date = `${then.getMonth() + 1} 月 ${then.getDate()} 日`;
  return then.getFullYear() === today.getFullYear() ? date : `${then.getFullYear()} 年 ${date}`;
}
