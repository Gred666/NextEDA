import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { locateHost } from "./host-locate";

const base = {
  env: {},
  appPath: join("D:", "repo", "apps", "desktop"),
  resourcesPath: join("C:", "app", "resources"),
  packaged: false,
  platform: "win32" as const,
};
const has =
  (...paths: string[]) =>
  (p: string) =>
    paths.includes(p);

describe("locateHost", () => {
  const debugBin = join("D:", "repo", "target", "debug", "nexteda-host.exe");
  const plugins = join("D:", "repo", "target", "plugins");

  it("开发时找仓库的 target/debug 和 target/plugins", () => {
    expect(locateHost({ ...base, exists: has(debugBin, plugins) })).toEqual({
      bin: debugBin,
      pluginsDir: plugins,
    });
  });

  it("没编过宿主就是没有，不抛错", () => {
    expect(locateHost({ ...base, exists: has(plugins) })).toBeUndefined();
  });

  it("安装包只认 resources 里的，不去找仓库路径", () => {
    const bin = join("C:", "app", "resources", "nexteda-host.exe");
    expect(locateHost({ ...base, packaged: true, exists: has(bin, debugBin, plugins) })).toEqual({ bin });
    expect(locateHost({ ...base, packaged: true, exists: has(debugBin) })).toBeUndefined();
  });

  it("环境变量能覆盖，指到不存在的文件仍然是没有", () => {
    const custom = join("E:", "x", "host.exe");
    expect(
      locateHost({ ...base, env: { NEXTEDA_HOST_BIN: custom }, exists: has(custom, debugBin) })?.bin,
    ).toBe(custom);
    expect(locateHost({ ...base, env: { NEXTEDA_HOST_BIN: custom }, exists: has(debugBin) })).toBeUndefined();
    expect(
      locateHost({ ...base, env: { NEXTEDA_PLUGINS_DIR: "E:/p" }, exists: has(debugBin) })?.pluginsDir,
    ).toBe("E:/p");
    expect(locateHost({ ...base, env: { NEXTEDA_DATA_DIR: "E:/d" }, exists: has(debugBin) })?.dataDir).toBe(
      "E:/d",
    );
    expect(locateHost({ ...base, exists: has(debugBin) })).not.toHaveProperty("dataDir");
  });

  it("非 Windows 的程序名没有 .exe", () => {
    const bin = join("D:", "repo", "target", "debug", "nexteda-host");
    expect(locateHost({ ...base, platform: "linux", exists: has(bin) })?.bin).toBe(bin);
  });
});
