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
      change: () => {},
      actions,
      host,
      board,
      onAuthorize: () => {},
    }),
  );
const stage = (board: ChatBoard | null) =>
  renderToStaticMarkup(
    createElement(Stage, {
      figure: null,
      board,
      facts: null,
      experience: {},
      onLookup: () => {},
      offline: false,
      hasProject: true,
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
    expect(html).toContain("7 个");
    expect(html).toContain("缺 project.md");
    expect(html).toContain("第 3 轮");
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

  it("没跑过就写没跑，不放示例", () => {
    const html = stage({ snapshot: { ...snapshot, evidence: [] } });
    expect(html).toContain("这次打开项目后跑过的检查");
    expect(html.match(/>没跑</g)).toHaveLength(6);
    expect(html).toContain("检查：没跑");
  });

  it("读不到最新状态时下面那一行说出来", () => {
    expect(stage({ snapshot, error: "host busy" })).toContain("读不到最新状态");
  });

  it("显示签名篡改告警、需求覆盖矩阵、可展开溯源入口、折叠历史结论与建议重检顺序", () => {
    const dagSnapshot: BoardSnapshot = {
      ...snapshot,
      status: {
        ...snapshot.status,
        tamperedNodesCount: 1,
        openDefeatersCount: 1,
        dagNodeCount: 4,
      },
      logProblems: ["DAG envelope signature invalid"],
      requirements: [
        {
          requirementId: "R-1",
          status: "verified",
          activePassCount: 1,
          openDefeaterCount: 0,
          staleSupportCount: 0,
        },
        {
          requirementId: "R-2",
          status: "defeated",
          activePassCount: 1,
          openDefeaterCount: 1,
          staleSupportCount: 0,
        },
      ],
      evidence: [
        {
          id: 10,
          subject: "电源纹波",
          verdict: "pass",
          source: "measurement",
          reference: "bench-1",
          stale: false,
          staleReasons: [],
          signerTrust: "verifiedLocal",
          openDefeaters: ["deadbeef1234"],
          instrument: "Rigol DS1054Z",
          reading: "28 mVpp",
        },
        {
          id: 9,
          subject: "已被替代的旧测试",
          verdict: "fail",
          source: "tool",
          reference: "old",
          stale: false,
          staleReasons: [],
          superseded: true,
        },
      ],
      recheckSteps: [
        {
          depth: 0,
          pluginId: "nexteda.eda-jlceda",
          tool: "jlceda_check_design",
          staleInputs: ["hardware/sch.epro"],
          affectedClaims: ["node-1"],
        },
      ],
    };
    const html = stage({ snapshot: dagSnapshot });
    expect(html).toContain('role="alert"');
    expect(html).toContain("发现证据签名或日志异常");
    expect(html).toContain("DAG envelope signature invalid");
    expect(html).toContain("需求覆盖");
    expect(html).toContain("[R-1]");
    expect(html).toContain("[R-2]");
    expect(html).toContain("已验证 1/2 · 1 项存在反驳");
    expect(html).toContain("电源纹波");
    expect(html).toContain("存在 1 条未解决反驳");
    expect(html).toContain("显示已替代历史（1）");
    expect(html).not.toContain("已被替代的旧测试");
    expect(html).toContain("溯源详情");
    expect(html).toContain("建议重检顺序");
    expect(html).toContain("jlceda_check_design");
    expect(html).toContain("需求 1/2 已验证");
    expect(html).toContain("1 处签名异常");
  });
});
