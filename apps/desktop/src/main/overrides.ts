// NEXTEDA_* 变量是开发和测试用的覆盖项（宿主程序、插件目录、数据目录、接口地址、直接信任项目）。
// 助手的命令能用 setx 把它们写进用户环境变量，下次打开应用就生效，所以安装包启动时先全部删掉。
// 删在应用自己的环境上，Worker、宿主和命令护栏拿到的是同一份，数据目录也就一致。
export function dropOverrides(env: Record<string, string | undefined>, packaged: boolean): void {
  if (!packaged) return;
  for (const name of Object.keys(env)) {
    if (name.toUpperCase().startsWith("NEXTEDA_")) delete env[name];
  }
}
