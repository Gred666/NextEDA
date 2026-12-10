// 发现四态和覆盖四档各用哪个标记（docs/桌面端M1交互.md「共同约定」的标记表）。同一个形状只有一种意思。
import type { MarkKind } from "../Mark";
import type { BaselineState, CoverageStatus, FindingState } from "./model";

export const STATE: Record<FindingState, { mark: MarkKind | null; text: string }> = {
  pass: { mark: "pass", text: "通过" },
  fail: { mark: "fail", text: "失败" },
  insufficient: { mark: "insufficient", text: "数据不足" },
  // 标记表里「不适用」只写字，不借别的形状
  inapplicable: { mark: null, text: "不适用" },
};

// 覆盖只说规则跑到了多少，不说好坏：不用 ●，也不用绿色
export const COVERAGE: Record<CoverageStatus, { mark: MarkKind; text: string }> = {
  full: { mark: "full", text: "已覆盖" },
  partial: { mark: "partial", text: "部分覆盖" },
  blind: { mark: "blind", text: "没覆盖" },
  disabled: { mark: "off", text: "已关闭" },
};

// 和导入基线比的结果，键受生成类型约束。只有基线里失败的结果才会变好（#84 的决定）：
// 这次通过就是修好了，没通过只是余量变好。没有基线时发现不带这个字段，不显示标记。
export const BASELINE: Record<BaselineState, (state: FindingState) => string> = {
  new: () => "新增",
  unchanged: () => "未变",
  worsened: () => "变差",
  absent: () => "已消失",
  improved: (state) => (state === "pass" ? "已修复" : "变好了，仍没通过"),
};
