// 打开的项目文件夹和对它的信任。信任是用户逐个项目做的决定：只读时助手不开本机命令、不写项目目录。
export interface ProjectView {
  /** 绝对路径；没打开项目是 null */
  dir: string | null;
  trusted: boolean;
}

export const PROJECT_GET_CHANNEL = "project:get";
export const PROJECT_OPEN_CHANNEL = "project:open";
export const PROJECT_CREATE_CHANNEL = "project:create";
export const PROJECT_TRUST_CHANNEL = "project:trust";
export const PROJECT_CLOSE_CHANNEL = "project:close";
export const PROJECT_EDA_FILES_CHANNEL = "project:eda-files";
export const PROJECT_EDA_OPEN_CHANNEL = "project:eda-open";
export const PROJECT_EXPORT_CHANNEL = "project:export";

export const PROJECT_RECENT_CHANNEL = "project:recent";
export const PROJECT_OPEN_RECENT_CHANNEL = "project:open-recent";
export const PROJECT_FORGET_CHANNEL = "project:forget";
export const PROJECT_NOTE_CHANNEL = "project:note";
export const PROJECT_KEEP_DRAWING_CHANNEL = "project:keep-drawing";
export const PROJECT_ROOT_CHANNEL = "project:root";
export const PROJECT_CHOOSE_ROOT_CHANNEL = "project:choose-root";

/** 首页「最近的项目」里最多记几个 */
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
  /** 最近一次同意过的原理图（`data:` 地址）；还没有就没有 */
  drawing?: string;
}

/** 渲染进程给的那句话最多看这么长 */
export const CREATE_TEXT_LIMIT = 2000;

export type OpenRecentResult = { ok: true; view: ProjectView } | { ok: false; reason: string };

/** 项目里的嘉立创工程文件（`.eprj3`），路径相对项目目录、用 `/` 分隔 */
export type EdaFilesResult = { ok: true; files: string[] } | { ok: false; reason: string };
export type EdaOpenResult = { ok: true } | { ok: false; reason: string };
/** 导出交付包：用户在系统的保存对话框里选了位置才开始；取消是 `started: false` 不带原因，选了位置却没能开始的带原因 */
export type ExportStart = { started: true } | { started: false; reason?: string };
