// 产品里用到的全部图标。Material Symbols 每个图标单独 `?raw` 引入，没引入的不进包；只用 Outlined 一套（design/设计.md 第 4 节）。
// 自绘的 EDA 图标照 Material Symbols 的规格：24 网格、方形关键线 18（3–21）、线宽 STROKE、方头线端。
import arrowBackSvg from "@material-symbols/svg-400/outlined/arrow_back.svg?raw";
import arrowUpwardSvg from "@material-symbols/svg-400/outlined/arrow_upward.svg?raw";
import blockSvg from "@material-symbols/svg-400/outlined/block.svg?raw";
import chevronRightSvg from "@material-symbols/svg-400/outlined/chevron_right.svg?raw";
import closeSvg from "@material-symbols/svg-400/outlined/close.svg?raw";
import folderOpenSvg from "@material-symbols/svg-400/outlined/folder_open.svg?raw";
import memorySvg from "@material-symbols/svg-400/outlined/memory.svg?raw";
import progressActivitySvg from "@material-symbols/svg-400/outlined/progress_activity.svg?raw";
import settingsSvg from "@material-symbols/svg-400/outlined/settings.svg?raw";
import { type Glyph, symbol } from "./Icon";

export const arrowBack = /* @__PURE__ */ symbol(arrowBackSvg);
export const folderOpen = /* @__PURE__ */ symbol(folderOpenSvg);
/** 展开：指向右，展开时转 90° */
export const chevronRight = /* @__PURE__ */ symbol(chevronRightSvg);
/** 设置：齿轮 */
export const settings = /* @__PURE__ */ symbol(settingsSvg);
/** 发送：向上的箭头（Gemini、Claude 的对话框都是它） */
export const arrowUpward = /* @__PURE__ */ symbol(arrowUpwardSvg);
/** 停止：实心方块，和发送占同一个位置 */
export const stop: Glyph = { viewBox: "0 0 24 24", fill: "M7 7h10v10H7Z" };
/** 去掉：输入框上「选中」那一行的叉 */
export const close = /* @__PURE__ */ symbol(closeSvg);
/** 关闭：覆盖里「包被关了」 */
export const block = /* @__PURE__ */ symbol(blockSvg);
/** 进行中：M3 环形进度的那段弧 */
export const progressActivity = /* @__PURE__ */ symbol(progressActivitySvg);
/** 器件：Material 的芯片图标正好是带引脚的器件，复用，不自绘 */
export const component = /* @__PURE__ */ symbol(memorySvg);

/** 网络：一段折线连着两个端点 */
export const net: Glyph = {
  viewBox: "0 0 24 24",
  stroke: "M6.5 17H11V7h6.5",
  fill: "M4.5 15a2 2 0 1 1 0 4a2 2 0 1 1 0-4Zm15-10a2 2 0 1 1 0 4a2 2 0 1 1 0-4Z",
};

/** 焊盘：方焊盘中间一个孔（通孔焊盘） */
export const pad: Glyph = {
  viewBox: "0 0 24 24",
  stroke: "M3.75 3.75h16.5v16.5H3.75ZM15.5 12a3.5 3.5 0 1 1-7 0a3.5 3.5 0 1 1 7 0Z",
};
