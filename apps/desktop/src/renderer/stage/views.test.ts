// 原来项目看板上的内容搬到了项目菜单和检查页（#331）：这里守着它们一项不少
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { BoardSnapshot, ChatBoard } from "../../shared/agent-protocol";
import type { HostView } from "../board/labels";
import { ProjectMenu } from "../project/ProjectMenu";
import type { ProjectActions } from "../project/useProjectActions";
import { Stage } from "./Stage";

const actions = { exportBusy: false, exportError: null, exportStatus: null } as unknown as ProjectActions;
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
const menu = (board: ChatBoard | null, host: HostView = { state: "connected", tools: 3 }) =>
  renderToStaticMarkup(
    createElement(ProjectMenu, {
      dir: "D:\\boards\\sensor",
      trusted: false,
      run: async () => {},
      actions,
      host,
      board,
      onAuthorize: () => {},
    }),
  );
const stage = (board: ChatBoard | null, tab: "sch" | "chk" = "chk") =>
  renderToStaticMarkup(
    createElement(Stage, {
      tab,
      onPick: () => {},
      onAsk: () => {},
      onRun: () => {},
      canRun: true,
      figure: null,
      board,
      facts: null,
      experience: {},
      onLookup: () => {},
      offline: false,
      hasProject: true,
    }),
  );

describe("项目菜单", () => {
  it("读不到工程时说一句；读得到就没什么要说的", () => {
    expect(menu(null, { state: "failed", message: "x" })).toContain("没能读取这个项目");
    expect(menu(null, { state: "none" })).toContain("没有找到读取工程的程序");
    expect(menu(null, { state: "stopped" })).toContain("助手已退出");
    expect(menu({ snapshot })).not.toContain('role="alert"');
  });

  it("只放用户会点的动作，不写内部状态", () => {
    const html = menu({ snapshot });
    for (const text of [
      "sensor",
      "只读",
      "信任此项目",
      "在嘉立创打开",
      "导出交付包",
      "换一个项目文件夹",
      "关闭这个项目",
    ])
      expect(html).toContain(text);
    for (const text of ["授权轮次", "谁在改", "更新于"]) expect(html).not.toContain(text);
  });

  it("取不到新状态：说明显示的是旧的", () => {
    const html = menu({ snapshot, error: "host busy" });
    expect(html).toContain("读不到最新状态");
    expect(html).toContain("host busy");
  });
});

describe("检查页", () => {
  it("失效的证据带原因，图签不把旧结果读成通过；宿主给的文字当文本，不当 HTML", () => {
    const html = stage({ snapshot });
    expect(stage({ snapshot }, "sch")).toContain("要重跑");
    expect(html).toContain("已失效：改了 a.txt");
    expect(html).toContain("&lt;b&gt;注入&lt;/b&gt;");
    expect(html).not.toContain("<b>注入</b>");
  });

  it("没跑过就写没跑，不放示例", () => {
    const html = stage({ snapshot: { ...snapshot, evidence: [] } });
    expect(html).toContain("打开项目后还没跑过检查。");
    expect(html).toContain("全部检查一遍");
    expect(html).toContain("没跑：原理图电气规则、");
    expect(stage({ snapshot: { ...snapshot, evidence: [] } }, "sch")).toContain(
      "<small>检查</small><span>没跑",
    );
  });

  it("读不到最新状态时图签上说出来", () => {
    expect(stage({ snapshot, error: "host busy" }, "sch")).toContain("读不到最新状态");
  });
});
