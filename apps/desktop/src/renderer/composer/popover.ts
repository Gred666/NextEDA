import type { SyntheticEvent } from "react";

/** 小窗右边对齐按钮，上面放得下就长在上面，放不下长在下面；高度不超过那一边剩的地方 */
export function placeBy(anchor: HTMLElement | null, pop: HTMLElement) {
  if (!anchor) return;
  const at = anchor.getBoundingClientRect();
  const above = at.top - 16;
  const below = innerHeight - at.bottom - 16;
  const up = above >= 440 || above >= below;
  pop.style.right = `${Math.max(8, innerWidth - at.right)}px`;
  pop.style.top = up ? "auto" : `${at.bottom + 8}px`;
  pop.style.bottom = up ? `${innerHeight - at.top + 8}px` : "auto";
  pop.style.maxHeight = `${up ? above : below}px`;
  pop.style.setProperty("--oy", up ? "100%" : "0%");
}

/** `<div popover>` 的 onBeforeToggle：要打开时先摆好位置 */
export const onOpening = (anchor: HTMLElement | null) => (e: SyntheticEvent<HTMLElement>) => {
  if ((e.nativeEvent as ToggleEvent).newState === "open") placeBy(anchor, e.currentTarget);
};
