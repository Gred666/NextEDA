import type { MouseEvent } from "react";

/**
 * 连点两下只算第一下：按下去以后，同一个地方可能已经换成别的按钮（「停一下」变成「接着跑」、「停止」变成
 * 「发送」），第二下会把刚做的事又反过来。挂在按钮外面那一层的 `onClickCapture` 上；键盘按的不受影响。
 */
export const firstClickOnly = (e: MouseEvent): void => {
  if (e.detail <= 1) return;
  e.preventDefault();
  e.stopPropagation();
};
