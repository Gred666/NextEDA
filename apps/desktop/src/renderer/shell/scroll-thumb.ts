/** 滑块在轨道里的位置和长短；内容没超出时没有滑块 */
export function thumbGeometry(view: number, content: number, offset: number) {
  if (content - view < 1) return null;
  const size = Math.min(view, Math.max(MIN_THUMB, (view * view) / content));
  const travel = view - size;
  const start = (Math.min(Math.max(offset, 0), content - view) / (content - view)) * travel;
  /** `ratio`：滑块拖 1 px，内容走多少 */
  return { start, size, ratio: travel > 0 ? (content - view) / travel : 0 };
}

const MIN_THUMB = 28;
