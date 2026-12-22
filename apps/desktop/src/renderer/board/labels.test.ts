import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { BoardSnapshot } from "../../shared/agent-protocol";
import { Board } from "./Board";
import {
  evidenceMark,
  handoverLabel,
  hostLabel,
  hostView,
  modeLabel,
  signatureLabel,
  sourceLabel,
  staleReason,
} from "./labels";

describe("看板的人话", () => {
  it("六级证据来源都有中文名，没见过的原样给", () => {
    expect(["measurement", "tool", "datasheet", "user", "inference", "unverified"].map(sourceLabel)).toEqual([
      "实测",
      "原生工具",
      "手册原页",
      "用户确认",
      "模型推断",
      "未验证",
    ]);
    expect(sourceLabel("whatever")).toBe("whatever");
  });

  it("球权：只读、你在改、助手可以动手", () => {
    expect(handoverLabel({ mode: "readonly", handoverMode: "readonly" })).toBe("只读，助手不写");
    expect(handoverLabel({ mode: "managed", handoverMode: "user_editing" })).toBe("你在手改，助手暂停写入");
    expect(handoverLabel({ mode: "managed", handoverMode: "host_controlled" })).toBe("助手可以动手");
    expect(modeLabel("readonly")).toBe("只读");
    expect(modeLabel("managed")).toContain("受管");
  });

  it("宿主给的英文失效原因翻成一句话，认不出的原样给", () => {
    expect(staleReason("bound file modified: hardware/a.txt")).toBe("改了 hardware/a.txt");
    expect(staleReason("bound file removed: x")).toBe("删了 x");
    expect(staleReason("something else")).toBe("something else");
  });

  it("失效的证据不能读成通过：一律虚线圈", () => {
    expect(evidenceMark({ verdict: "pass", stale: false })).toBe("pass");
    expect(evidenceMark({ verdict: "pass", stale: true })).toBe("none");
    expect(evidenceMark({ verdict: "fail", stale: false })).toBe("fail");
    expect(evidenceMark({ verdict: "unverified", stale: false })).toBe("none");
    expect(signatureLabel("unsigned-local")).toBe("本机自带，未签名");
    expect(signatureLabel("unsigned")).toBe("未签名");
    expect(signatureLabel("something-new")).toBe("签名状态未知"); // 不把没见过的英文原样给人看
  });
});

const snapshot: BoardSnapshot = {
  at: Date.UTC(2026, 11, 17, 4, 5, 6),
  status: {
    mode: "managed",
    handoverMode: "host_controlled",
    approvalEpoch: 3,
    docsPresent: [],
    fileCount: 7,
    staleEvidenceCount: 1,
  },
  evidence: [
    {
      id: 1,
      subject: "<b>注入</b>",
      verdict: "pass",
      source: "tool",
      reference: "r",
      stale: true,
      staleReasons: ["bound file modified: a.txt"],
    },
  ],
  plugins: [],
};
const render = (props: Partial<Parameters<typeof Board>[0]>) =>
  renderToStaticMarkup(
    createElement(Board, {
      hasProject: true,
      host: { state: "connected", tools: 3 },
      board: null,
      pendingDecisions: 0,
      ...props,
    }),
  );

describe("顶栏的项目状态", () => {
  it("助手进程在重启（打开、信任项目都会重启）：说正在连接，不说没有找到程序", () => {
    const starting = hostView({ phase: "starting" });
    expect(starting).toEqual({ state: "starting" });
    expect(hostLabel(starting, true)).toBe("正在连接项目…");
    expect(hostLabel(starting, false)).toBe("还没有打开项目");
    expect(hostLabel(hostView({ phase: "crashed", reason: "x" }), true)).toBe("助手已退出，项目没有连上");
  });

  it("进程就绪后按宿主报的说", () => {
    const ready = (host: Parameters<typeof hostLabel>[0]) => hostView({ phase: "ready", host } as never);
    expect(hostLabel(ready({ state: "connected", tools: 3 }), true)).toBe("项目已连接");
    expect(hostLabel(ready({ state: "failed", message: "x" }), true)).toBe("项目连接失败");
    expect(hostLabel(ready({ state: "none" }), true)).toBe("没有找到读取工程的程序");
    expect(hostLabel(ready({ state: "none" }), false)).toBe("还没有打开项目");
  });
});

describe("Board", () => {
  it("没有项目、宿主失败、等第一份数据：各说各的", () => {
    expect(render({ hasProject: false })).toContain("打开项目文件夹后");
    expect(render({ host: { state: "failed", message: "x" } })).toContain("没能读取这个项目");
    expect(render({ host: { state: "none" } })).toContain("没有找到读取工程的程序");
    expect(render({})).toContain("正在读取工程状态");
    expect(render({ host: { state: "starting" } })).toContain("正在读取工程状态");
    expect(render({ host: { state: "stopped" } })).toContain("助手已退出");
  });

  it("有数据：状态、失效的证据带原因、文档缺失、待拍板条数；宿主给的文字当文本，不当 HTML", () => {
    const html = render({ board: { snapshot }, pendingDecisions: 2 });
    expect(html).toContain("7 个");
    expect(html).toContain("缺 project.md");
    expect(html).toContain("1 条 · 1 条已失效");
    expect(html).toContain("已失效：改了 a.txt");
    expect(html).toContain("2 张决策卡在等你回答");
    expect(html).toContain("&lt;b&gt;注入&lt;/b&gt;");
    expect(html).not.toContain("<b>注入</b>");
  });

  it("取不到新状态：保留上一份并说明", () => {
    const html = render({ board: { snapshot, error: "host busy" } });
    expect(html).toContain("读不到最新状态");
    expect(html).toContain("host busy");
    expect(html).toContain("7 个");
  });
});
