// 原来项目看板上的内容搬到了项目菜单和检查页（#331）：这里守着它们一项不少
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { BoardSnapshot, ChatBoard } from "../../shared/agent-protocol";
import type { HostView } from "../board/labels";
import { PageDesk } from "../page/page-bridge";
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
      key: "a",
      subject: "<b>注入</b>",
      verdict: "pass",
      source: "tool",
      reference: "r",
      stale: true,
      staleReasons: ["bound file modified: a.txt"],
    },
  ],
  plugins: [],
  requirements: [],
  logProblems: [],
};
const menu = (board: ChatBoard | null, host: HostView = { state: "connected", tools: 3 }) =>
  renderToStaticMarkup(
    createElement(ProjectMenu, {
      dir: "D:\\boards\\sensor",
      trusted: false,
      change: () => {},
      actions,
      host,
      board,
      onAuthorize: () => {},
      onOpenPage: () => {},
    }),
  );
const stage = (board: ChatBoard | null) =>
  renderToStaticMarkup(
    createElement(Stage, {
      figure: null,
      board,
      parts: null,
      offline: false,
      hasProject: true,
      shown: { pages: {}, latest: null },
      flows: { items: [], workflows: null, models: null, act: () => {} },
      pageLink: { desk: new PageDesk(), open: () => {}, call: () => {} },
      wanted: null,
      onAuthorize: () => {},
      actions,
    }),
  );

describe("项目菜单", () => {
  it("还没有数据时按宿主状态各说各的", () => {
    expect(menu(null, { state: "failed", message: "x" })).toContain("没能读取这个项目");
    expect(menu(null, { state: "none" })).toContain("没有找到读取工程的程序");
    expect(menu(null)).toContain("正在读取工程状态");
    expect(menu(null, { state: "starting" })).toContain("正在读取工程状态");
    expect(menu(null, { state: "stopped" })).toContain("助手已退出");
  });

  it("有数据：项目名、信任状态、动作、工程状态、文档缺失", () => {
    const html = menu({ snapshot });
    for (const text of ["sensor", "只读", "信任此项目", "导出交付包", "换一个项目文件夹", "关闭这个项目"])
      expect(html).toContain(text);
    expect(html).toContain("7 个");
    expect(html).toContain("缺 project.md");
    expect(html).toContain("第 3 轮");
  });

  it("有插件认得工程文件，才有打开它的按钮；认得的不止一种就不写用哪个", () => {
    const plugin = (id: string, openWith: string) => ({
      id,
      name: id,
      version: "1",
      kind: "wasm",
      vouched: "",
      projectFiles: [{ extension: id, openWith }],
    });
    const html = (plugins: BoardSnapshot["plugins"]) => menu({ snapshot: { ...snapshot, plugins } });
    expect(html([])).not.toContain("打开工程文件");
    expect(html([plugin("a", "甲"), plugin("b", "甲")])).toContain("用甲打开");
    expect(html([plugin("a", "甲"), plugin("b", "乙")])).toContain("打开工程文件");
    expect(stage({ snapshot: { ...snapshot, plugins: [plugin("a", "甲")] } })).toContain("用甲打开");
  });

  it("取不到新状态：保留上一份并说明", () => {
    const html = menu({ snapshot, error: "host busy" });
    expect(html).toContain("读不到最新状态");
    expect(html).toContain("host busy");
    expect(html).toContain("7 个");
  });
});

describe("检查页", () => {
  it("失效的证据带原因，下面一行写条数；宿主给的文字当文本，不当 HTML", () => {
    const html = stage({ snapshot });
    expect(html).toContain("1 条检查记录 · 1 条已失效");
    expect(html).toContain("已失效：改了 a.txt");
    expect(html).toContain("&lt;b&gt;注入&lt;/b&gt;");
    expect(html).not.toContain("<b>注入</b>");
  });

  it("还没有结论就照实说，不放示例", () => {
    const html = stage({ snapshot: { ...snapshot, evidence: [] } });
    expect(html.match(/还没有检查结论/g)).toHaveLength(2);
  });

  it("读不到最新状态时下面那一行说出来", () => {
    expect(stage({ snapshot, error: "host busy" })).toContain("读不到最新状态");
  });
});
