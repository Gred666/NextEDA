// 找工程宿主程序和插件目录。开发时在仓库的 target/debug 和 plugins 下；安装包把它们放进 resources
// （打包宿主还没做，docs/桌面端.md「留给后续」）。NEXTEDA_HOST_BIN / NEXTEDA_PLUGINS_DIR / NEXTEDA_DATA_DIR 能覆盖，给测试用。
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
  /** 连宿主时报的版本，和名字一起记进用户确认过的证据 */
  appVersion?: string;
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
  const pluginsDir =
    options.env.NEXTEDA_PLUGINS_DIR?.trim() ||
    [join(options.resourcesPath, "plugins"), join(repo, "plugins")].find(exists);
  const dataDir = options.env.NEXTEDA_DATA_DIR?.trim();
  return { bin, ...(pluginsDir ? { pluginsDir } : {}), ...(dataDir ? { dataDir } : {}) };
}
