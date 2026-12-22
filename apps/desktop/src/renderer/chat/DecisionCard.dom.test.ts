// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import { DecisionCard } from "./DecisionCard";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const decision = {
  type: "decision" as const,
  id: "d2",
  category: "native_eda_write" as const,
  action: "workspace_promote_workcopy",
  summary: "写入 board.txt",
  state: "pending" as const,
};

function mount(notBefore: number) {
  const host = document.body.appendChild(document.createElement("div"));
  const onDecide = vi.fn();
  act(() =>
    createRoot(host).render(
      createElement(DecisionCard, { decision, shownBeside: false, notBefore, onDecide }),
    ),
  );
  const press = (label: string) =>
    act(() => [...host.querySelectorAll("button")].find((b) => b.textContent === label)?.click());
  return { onDecide, press };
}

describe("决定卡的按钮", () => {
  it("上一张刚答完，紧跟着的「同意」不算数；「不同意」不受影响", () => {
    const early = mount(performance.now() + 60_000);
    early.press("同意写入");
    expect(early.onDecide).not.toHaveBeenCalled();
    early.press("不同意");
    expect(early.onDecide).toHaveBeenCalledWith(false);
    const later = mount(0);
    later.press("同意写入");
    expect(later.onDecide).toHaveBeenCalledWith(true);
  });
});
