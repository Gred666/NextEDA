// 打开的项目文件夹和对它的信任。信任是用户逐个项目做的决定：只读时助手不开本机命令、不写项目目录。
import type { DiffImage } from "./agent-protocol";

export interface ProjectView {
  /** 绝对路径；没打开项目是 null */
  dir: string | null;
  trusted: boolean;
}

export const PROJECT_GET_CHANNEL = "project:get";
export const PROJECT_OPEN_CHANNEL = "project:open";
export const PROJECT_TRUST_CHANNEL = "project:trust";
export const PROJECT_CLOSE_CHANNEL = "project:close";
export const PROJECT_FILES_CHANNEL = "project:files";
export const PROJECT_FILE_OPEN_CHANNEL = "project:file-open";
export const PROJECT_EXPORT_CHANNEL = "project:export";

export const PROJECT_RECENT_CHANNEL = "project:recent";
export const PROJECT_OPEN_RECENT_CHANNEL = "project:open-recent";
export const PROJECT_FORGET_CHANNEL = "project:forget";
export const PROJECT_NOTE_CHANNEL = "project:note";
export const PROJECT_LOOK_CHANNEL = "project:look";

/** 首页最多摆几个项目 */
export const RECENT_LIMIT = 8;

/** 离开时的状态。只记这几个枚举值，不把对话里的字写进设置文件 */
export const RECENT_STATUSES = ["new", "working", "waiting", "answered", "failed", "stopped"] as const;
export type RecentStatus = (typeof RECENT_STATUSES)[number];

export interface RecentProject {
  dir: string;
  status: RecentStatus;
  /** 最近一次打开或状态变化的时间（毫秒） */
  at: number;
  /** 目录已经不在原处 */
  missing: boolean;
}

/** 一个项目在首页上的样子。图是插件画的，不可信 */
export type ProjectLook =
  /** 板子，SVG 原文 */
  | { board: string }
  /** 还没画过板子：上次写进工程的原理图 */
  | { sheet: DiffImage };

export type OpenRecentResult = { ok: true; view: ProjectView } | { ok: false; reason: string };

/** 项目里的一个工程文件：路径相对项目目录、用 `/` 分隔，和它用什么打开 */
export interface ProjectFile {
  file: string;
  openWith: string;
}
export type ProjectFilesResult = { ok: true; files: ProjectFile[] } | { ok: false; reason: string };
export type FileOpenResult = { ok: true } | { ok: false; reason: string };
/** 导出交付包：用户在系统的保存对话框里选了位置才开始；取消是 `started: false` 不带原因，选了位置却没能开始的带原因 */
export type ExportStart = { started: true } | { started: false; reason?: string };
