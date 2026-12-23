import { describe, expect, it } from "vitest";
import type { EdaStatus, HostStatus } from "../../shared/agent-protocol";
import type { SettingsView } from "../../shared/settings";
import { DEFAULT_SETTINGS } from "../../shared/settings";
import { EDA_DOWNLOAD_URL, type GuideInput, guideSteps } from "./steps";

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
const connected: HostStatus = { state: "connected", tools: 17 };
const input = (over: Partial<GuideInput> = {}): GuideInput => ({
  settings: view({ keys: { ...noKeys, anthropic: true } }),
  project: { dir: "D:/p", trusted: true },
  host: connected,
  eda: { state: "ready", build: "4.1.123.e61f456f", warning: false },
  edaDismissed: false,
  ...over,
});
const eda = (status: EdaStatus, over: Partial<GuideInput> = {}) =>
  guideSteps(input({ eda: status, ...over }));
const edaStep = (steps: ReturnType<typeof guideSteps>) => steps.find((s) => s.id === "eda");

describe("第一次使用的指引", () => {
  it("主程是 DeepSeek 或通义千问时，指引说的是那一家", () => {
    for (const [provider, name] of [
      ["deepseek", "DeepSeek"],
      ["qwen", "通义千问 Qwen"],
    ] as const) {
      const settings = { lead: { provider, model: "m", effort: "medium" as const } };
      const other = view({ settings, keys: { ...noKeys, anthropic: true } });
      expect(guideSteps(input({ settings: other }))[0]?.text).toContain(`现在选的是 ${name}，还没有它的密钥`);
      expect(
        guideSteps(input({ settings: view({ settings, keys: { ...noKeys, [provider]: true } }) })),
      ).toEqual([]);
    }
  });

  it("三步都没事：不显示", () => {
    expect(guideSteps(input())).toEqual([]);
  });

  it("一家密钥都没有：先选厂商，不预设哪家", () => {
    const step = guideSteps(input({ settings: view() }))[0];
    expect(step).toMatchObject({ id: "key", done: false, choose: true, actions: [{ id: "open-settings" }] });
    expect(`${step?.title}${step?.text}`).not.toMatch(/Anthropic|Claude|DeepSeek|Qwen/);
    expect(guideSteps(input({ settings: view({ envKeys: { ...noKeys, anthropic: true } }) }))).toEqual([]);
  });

  it("手里有别家的密钥：不催填新的，给「改用」；没有默认模型的那几家只能去设置", () => {
    const step = guideSteps(input({ settings: view({ envKeys: { ...noKeys, deepseek: true } }) }))[0];
    expect(step?.choose).toBeUndefined();
    expect(step).toMatchObject({ switchTo: "deepseek" });
    expect(step?.actions.map((a) => a.id)).toEqual(["switch-provider", "open-settings"]);
    const openai = guideSteps(input({ settings: view({ keys: { ...noKeys, openai: true } }) }))[0];
    expect(openai?.choose).toBeUndefined();
    expect(openai?.actions.map((a) => a.id)).toEqual(["open-settings"]);
  });

  it("还没打开项目：说清后果，带一个选文件夹的按钮；嘉立创那一步说要等项目", () => {
    const steps = guideSteps(input({ project: { dir: null, trusted: false }, eda: null }));
    expect(steps[1]).toMatchObject({ id: "project", done: false });
    expect(steps[1]?.actions.map((a) => a.id)).toEqual(["open-project"]);
    expect(steps[1]?.text).toContain("读不到你的工程文件");
    expect(edaStep(steps)?.text).toContain("打开项目后");
    expect(edaStep(steps)?.actions).toEqual([]);
  });

  it("设置还没读到：不拿「没有密钥」吓人", () => {
    expect(guideSteps(input({ settings: null }))).toEqual([]);
  });

  describe("嘉立创EDA 专业版", () => {
    it("没装：下载（官方页）、重新检查、我不用；说明里写清不用它还能干什么", () => {
      const step = edaStep(eda({ state: "not_installed" }));
      expect(step?.text).toContain("没找到嘉立创EDA 专业版");
      expect(step?.actions.map((a) => a.id)).toEqual(["download", "recheck", "dismiss-eda"]);
      expect(EDA_DOWNLOAD_URL).toBe("https://lceda.cn/page/download");
    });

    it("版本不认识：说是哪个版本、不会用它改工程；重新检查", () => {
      const step = edaStep(eda({ state: "unsupported", build: "4.1.99", message: "older" }));
      expect(step).toMatchObject({ mark: "fail", actions: [{ id: "recheck" }, { id: "dismiss-eda" }] });
      expect(step?.text).toContain("4.1.99");
      expect(step?.text).toContain("还没有验证过");
      expect(edaStep(eda({ state: "unsupported", message: "x" }))?.text).toContain("这个版本");
    });

    it("要授权：已信任和只读的项目都给「授权嘉立创插件」；只读时说清只记在本机、信任后要再授权", () => {
      const button = [{ id: "authorize", label: "授权嘉立创插件", primary: true }];
      const trusted = edaStep(eda({ state: "needs_authorization" }));
      expect(trusted?.actions).toEqual(button);
      const readonly = edaStep(
        eda({ state: "needs_authorization" }, { project: { dir: "D:/p", trusted: false } }),
      );
      expect(readonly?.actions).toEqual(button);
      expect(readonly?.text).toContain("不写进项目");
      expect(readonly?.text).toContain("要再授权一次");
      expect(readonly?.text).not.toContain("不能授权");
    });

    it("授权卡开着时指引仍显示（在等人，不是在等机器）", () => {
      expect(eda({ state: "authorizing" }).length).toBe(3);
    });

    it("授权卡开着：说卡在对话里等你；检查失败带原因；插件没带：重新安装", () => {
      expect(edaStep(eda({ state: "authorizing" }, { settings: view() }))?.text).toContain(
        "授权卡已经发到对话里",
      );
      const failed = edaStep(eda({ state: "failed", message: "Request timed out" }));
      expect(failed?.text).toContain("等了太久没有回应");
      expect(failed?.text).not.toContain("Request");
      expect(failed?.detail).toBe("Request timed out");
      expect(failed?.actions.map((a) => a.id)).toEqual(["recheck"]);
      expect(edaStep(eda({ state: "plugin_missing" }))?.text).toContain("重新安装");
    });

    it("宿主没连上或没找到：检查不了，照实说，不显示按钮", () => {
      expect(edaStep(eda({ state: "idle" }, { host: { state: "failed", message: "x" } }))).toMatchObject({
        mark: "fail",
        actions: [],
      });
      // 助手进程在重启：宿主的情况还不知道，不能说没有找到程序
      expect(edaStep(eda({ state: "idle" }, { host: { state: "starting" } }))?.text ?? "").not.toContain(
        "没有找到",
      );
      // 崩溃卡已经说了并给了重启按钮，指引整个不出现
      expect(eda({ state: "idle" }, { host: { state: "stopped" } })).toEqual([]);
      expect(edaStep(eda({ state: "idle" }, { host: { state: "none" } }))?.text).toContain(
        "没有找到读取工程的程序",
      );
    });

    it("正在检查不单独弹出指引；有别的事要做时一起显示进度", () => {
      expect(eda({ state: "checking" })).toEqual([]);
      expect(guideSteps(input({ eda: null }))).toEqual([]);
      const steps = eda({ state: "checking" }, { settings: view() });
      expect(edaStep(steps)).toMatchObject({ mark: "progress" });
    });

    it("装好了：打勾；有别的事时显示，没事就不显示", () => {
      expect(edaStep(guideSteps(input({ settings: view() })))).toMatchObject({ mark: "pass", done: true });
      const warned = edaStep(
        guideSteps(input({ settings: view(), eda: { state: "ready", build: "4.1.128", warning: true } })),
      );
      expect(warned?.text).toContain("比验证过的新");
    });

    it("选了「不用嘉立创」：这一步不列，别的步还照常", () => {
      expect(eda({ state: "not_installed" }, { edaDismissed: true })).toEqual([]);
      const steps = eda({ state: "not_installed" }, { edaDismissed: true, settings: view() });
      expect(steps.map((s) => s.id)).toEqual(["key", "project"]);
    });
  });
});
