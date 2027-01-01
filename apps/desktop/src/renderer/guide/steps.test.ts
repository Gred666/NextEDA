import { describe, expect, it } from "vitest";
import type { BoardPlugin } from "../../shared/agent-protocol";
import type { SettingsView } from "../../shared/settings";
import { DEFAULT_SETTINGS } from "../../shared/settings";
import { type GuideInput, guideSteps } from "./steps";

const noKeys = {
  anthropic: false,
  openai: false,
  gemini: false,
  deepseek: false,
  qwen: false,
  custom: false,
};
const view = (over: Partial<SettingsView> = {}): SettingsView => ({
  settings: DEFAULT_SETTINGS,
  keys: noKeys,
  envKeys: noKeys,
  encryption: { available: true },
  ...over,
});
const plugin = (authorized?: boolean): BoardPlugin => ({
  id: "a.b",
  name: "甲",
  version: "1",
  kind: "wasm",
  vouched: "",
  ...(authorized === undefined ? {} : { authorized }),
});
const steps = (over: Partial<GuideInput> = {}) =>
  guideSteps({
    settings: view({ keys: { ...noKeys, anthropic: true } }),
    project: { dir: "D:/p", trusted: true },
    plugins: [plugin(true)],
    pluginsDismissed: false,
    ...over,
  });

describe("第一次使用的指引", () => {
  it("都没事：不显示；设置、项目、插件还没读到时也不吓人", () => {
    expect(steps()).toEqual([]);
    expect(steps({ settings: null, project: null, plugins: null })).toEqual([]);
  });

  it("没填密钥：说的是主程用的那一家；设置页保存的和环境变量里的都算有，别家的不算", () => {
    for (const [provider, name] of [
      ["anthropic", "Anthropic"],
      ["deepseek", "DeepSeek"],
      ["qwen", "通义千问 Qwen"],
    ] as const) {
      const settings = { lead: { provider, model: "m", effort: "medium" as const } };
      const [step] = steps({ settings: view({ settings }) });
      expect(step?.text).toContain(`还没有 ${name}`);
      expect(step?.actions.map((a) => a.id)).toEqual(["open-settings"]);
      const has = { ...noKeys, [provider]: true };
      expect(steps({ settings: view({ settings, keys: has }) })).toEqual([]);
      expect(steps({ settings: view({ settings, envKeys: has }) })).toEqual([]);
      expect(steps({ settings: view({ settings, keys: { ...noKeys, openai: true } }) })).toHaveLength(1);
    }
  });

  it("还没打开项目：说清后果，带一个选文件夹的按钮；排在密钥后面", () => {
    const found = steps({ settings: view(), project: { dir: null, trusted: false }, plugins: null });
    expect(found.map((s) => s.id)).toEqual(["key", "project"]);
    expect(found[1]?.text).toContain("读不到你的工程文件");
    expect(found[1]?.actions.map((a) => a.id)).toEqual(["open-project"]);
  });

  it("插件一个都没授权才提，资料包不算；授权过一个、或用户说先不管，就不提", () => {
    const [step] = steps({ plugins: [plugin(false), plugin(false), plugin()] });
    expect(step?.text).toContain("有 2 个插件还没经你授权");
    expect(step?.text).not.toContain("只读");
    expect(step?.actions.map((a) => a.id)).toEqual(["show-plugins", "dismiss-plugins"]);
    expect(steps({ plugins: [plugin(false), plugin(true)] })).toEqual([]);
    expect(steps({ plugins: [plugin()] })).toEqual([]);
    expect(steps({ plugins: [plugin(false)], pluginsDismissed: true })).toEqual([]);
  });

  it("只读项目：先说清授权不写进项目、信任以后要再授权一次", () => {
    const [step] = steps({ plugins: [plugin(false)], project: { dir: "D:/p", trusted: false } });
    expect(step?.text).toContain("不写进项目");
    expect(step?.text).toContain("要再授权一次");
  });
});
