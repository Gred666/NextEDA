// 打开的项目文件夹和对它的信任。信任是用户逐个项目做的决定：只读时助手不开本机命令、不写项目目录。
export interface ProjectView {
  /** 绝对路径；没打开项目是 null */
  dir: string | null;
  trusted: boolean;
}

export const PROJECT_GET_CHANNEL = "project:get";
export const PROJECT_OPEN_CHANNEL = "project:open";
export const PROJECT_TRUST_CHANNEL = "project:trust";
export const PROJECT_CLOSE_CHANNEL = "project:close";
export const PROJECT_EDA_FILES_CHANNEL = "project:eda-files";
export const PROJECT_EDA_OPEN_CHANNEL = "project:eda-open";
export const PROJECT_EXPORT_CHANNEL = "project:export";

/** 项目里的嘉立创工程文件（`.eprj3`），路径相对项目目录、用 `/` 分隔 */
export type EdaFilesResult = { ok: true; files: string[] } | { ok: false; reason: string };
export type EdaOpenResult = { ok: true } | { ok: false; reason: string };
/** 导出交付包：用户在系统的保存对话框里选了位置才开始；取消是 `started: false` 不带原因，选了位置却没能开始的带原因 */
export type ExportStart = { started: true } | { started: false; reason?: string };
