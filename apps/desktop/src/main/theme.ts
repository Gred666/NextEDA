// 窗口外壳跟着系统亮暗走（#115）：系统画的窗口按钮（titleBarOverlay）和窗口底色由主进程设，
// 颜色取 src/renderer/tokens.css 里同名角色的值，theme.test.ts 核对两边没走样。
import type { BrowserWindow, TitleBarOverlayOptions } from "electron";

/** 顶栏高度，和 tokens.css 的 --titlebar-height 一致 */
export const TITLEBAR_HEIGHT = 40;

interface Palette {
  /** --color-surface：窗口底色，页面没画出来前也不闪白 */
  surface: string;
  /** --color-surface-container：顶栏底色，窗口按钮的底和它一样 */
  surfaceContainer: string;
  /** --color-on-surface-variant：窗口按钮的符号色 */
  onSurfaceVariant: string;
}

export const PALETTE: Record<"light" | "dark", Palette> = {
  light: { surface: "#f6fafa", surfaceContainer: "#eaefef", onSurfaceVariant: "#3e4949" },
  dark: { surface: "#111414", surfaceContainer: "#1d2020", onSurfaceVariant: "#bcc9c9" },
};

export function titleBarOverlay(dark: boolean): TitleBarOverlayOptions {
  const p = PALETTE[dark ? "dark" : "light"];
  return { color: p.surfaceContainer, symbolColor: p.onSurfaceVariant, height: TITLEBAR_HEIGHT };
}

export const windowBackground = (dark: boolean): string => PALETTE[dark ? "dark" : "light"].surface;

/** 系统切换亮暗后，已经开着的窗口跟着换 */
export function applyTheme(win: BrowserWindow, dark: boolean): void {
  win.setBackgroundColor(windowBackground(dark));
  // setTitleBarOverlay 只在 Windows 和 Linux 有（electron.d.ts 标 @platform win32,linux）；macOS 的红绿灯由系统画
  if (process.platform !== "darwin") win.setTitleBarOverlay(titleBarOverlay(dark));
}
