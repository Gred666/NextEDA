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
