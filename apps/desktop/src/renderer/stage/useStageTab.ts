import { useState } from "react";
import type { Figure } from "../chat/chat-state";
import { useSheetFocus } from "../sheet/focus";

export const STAGE_TABS = [
  ["sch", "原理图"],
  ["pcb", "PCB"],
  ["look", "外观"],
  ["bom", "物料"],
  ["chk", "检查"],
] as const;
export type StageTab = (typeof STAGE_TABS)[number][0];

/** 现在看哪一页。页签在标题栏、内容在图那一块，所以状态放在两者之上 */
export function useStageTab(figure: Figure | null) {
  const [tab, setTab] = useState<StageTab>(figure ? "sch" : "chk");
  // 来了一张新图（新的决策卡）就翻到原理图页；渲染中改自己的状态，免得先画一帧旧页
  const [seen, setSeen] = useState(figure?.id);
  if (figure && figure.id !== seen) {
    setSeen(figure.id);
    setTab("sch");
  }
  // 有人点了位号：翻到原理图页
  const turn = useSheetFocus((s) => s.turn);
  const [heard, setHeard] = useState(turn);
  if (turn !== heard) {
    setHeard(turn);
    setTab("sch");
  }
  return [tab, setTab] as const;
}
