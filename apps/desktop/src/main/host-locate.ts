// 找工程宿主程序。安装包把它放进 resources；开发时在仓库的 target/debug 下，另外直接运行 target/plugins 里的插件（scripts/build-plugins.mjs 拼出来的），
// 安装包里的插件都是装上的，没有这样的文件夹。
// NEXTEDA_HOST_BIN / NEXTEDA_PLUGINS_DIR / NEXTEDA_DATA_DIR 能覆盖，给测试用。
import { existsSync } from "node:fs";
import { join } from "node:path";

export interface HostLocation {
  bin: string;
  pluginsDir?: string;
  /** 用户数据目录，不设就用宿主自己的默认位置。只在这里定一次：凡是拉起宿主程序的地方都用这个值 */
  dataDir?: string;
  /** 助手的命令读不到、写不了的应用目录（设置和密钥） */
  privateDirs?: string[];
  /** 助手的命令能读不能改的目录（安装目录） */
  readOnlyDirs?: string[];
}

export function locateHost(options: {
  env: Readonly<Record<string, string | undefined>>;
  appPath: string;
  resourcesPath: string;
  packaged: boolean;
  platform: NodeJS.Platform;
  exists?: (path: string) => boolean;
}): HostLocation | undefined {
  const exists = options.exists ?? existsSync;
  const exe = options.platform === "win32" ? "nexteda-host.exe" : "nexteda-host";
  const repo = join(options.appPath, "..", "..");
  const candidates = options.packaged
    ? [join(options.resourcesPath, exe)]
    : [join(repo, "target", "debug", exe), join(repo, "target", "release", exe)];
  const bin = options.env.NEXTEDA_HOST_BIN?.trim() || candidates.find(exists);
  if (!bin || !exists(bin)) return undefined;
  const built = join(repo, "target", "plugins");
  const pluginsDir =
    options.env.NEXTEDA_PLUGINS_DIR?.trim() || (!options.packaged && exists(built) ? built : undefined);
  const dataDir = options.env.NEXTEDA_DATA_DIR?.trim();
  return { bin, ...(pluginsDir ? { pluginsDir } : {}), ...(dataDir ? { dataDir } : {}) };
}
