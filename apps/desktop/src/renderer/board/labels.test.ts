import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  evidenceMark,
  handoverLabel,
  hostLabel,
  hostView,
  logProblem,
  modeLabel,
  objectLabel,
  requirementState,
  reviewLabel,
  signatureLabel,
  sourceLabel,
  staleReason,
} from "./labels";

describe("看板的人话", () => {
  it("六级证据来源都有中文名，没见过的原样给", () => {
    expect(
      ["measurement", "tool", "datasheet", "user", "inference", "unverified"].map((source) =>
        sourceLabel({ source }),
      ),
    ).toEqual([
      "用仪器或实物量过",
      "检查程序跑出来的",
      "对照器件手册原页核的",
      "你确认过",
      "AI 推断的，没有实际核过",
      "还没有人核过",
    ]);
    expect(sourceLabel({ source: "whatever" })).toBe("whatever");
    const by = {
      plugin: "acme.rules",
      version: "1.2.0",
      tool: "drc",
      at: new Date(2026, 11, 30, 9, 5).getTime(),
    };
    expect(sourceLabel({ source: "tool", by })).toBe("acme.rules 1.2.0 的 drc 查的，12-30 09:05");
    expect(sourceLabel({ source: "tool", by: { ...by, script: true } })).toBe(
      "助手自己写的脚本查的（acme.rules 1.2.0 跑的），12-30 09:05",
    );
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

  /** 宿主的原话（左边是例子，右边是写在哪个文件、哪几段字），和给人看的话 */
  const said: [reason: string, file: string, parts: string[], shown: string][] = [
    ["bound file modified: a b.txt", "workspace/judge.rs", ["bound file modified: "], "改了 a b.txt"],
    ["bound file removed: x", "workspace/judge.rs", ["bound file removed: "], "删了 x"],
    [
      "project fingerprints changed since recording",
      "workspace/judge.rs",
      ["project fingerprints changed since recording"],
      "工程改过，它没写明只看哪些文件",
    ],
    [
      "checked on work copy r-1; the project does not hold that content",
      "workspace/judge.rs",
      ["checked on work copy ", "; the project does not hold that content"],
      "在工作副本 r-1 上查的，工程里现在不是那份内容",
    ],
    [
      "work copy r-1 was discarded",
      "workspace/judge.rs",
      ["work copy ", " was discarded"],
      "工作副本 r-1 已经扔掉",
    ],
    ["#7 took its place", "workspace/judge.rs", [" took its place"], "你定了以第 7 条为准"],
    [
      "#7 is the same check made later",
      "workspace/judge.rs",
      [" is the same check made later"],
      "第 7 条是后来重做的同一项检查",
    ],
    [
      "requirement [R-1] changed in project.md",
      "evidence_deps.rs",
      ['"requirement"', " changed in "],
      "需求 R-1 改了",
    ],
    [
      "decision [D-2] removed from decisions.md",
      "evidence_deps.rs",
      ['"decision"', " removed from "],
      "取舍 D-2 删了",
    ],
    [
      "requirement [R-1] now appears more than once in project.md",
      "evidence_deps.rs",
      [" now appears more than once in "],
      "project.md 里有不止一条 R-1，分不清说的是哪条需求",
    ],
    ["project.md removed", "evidence_deps.rs", [' removed"'], "删了 project.md"],
    ["cannot compare req:R-1: too large", "evidence_deps.rs", ["cannot compare "], "读不出 req:R-1，没法比"],
    [
      "datasheet 0123456789ab is no longer in the project",
      "evidence_deps.rs",
      [" is no longer in the project"],
      "手册换过或删了",
    ],
    [
      'recorded on another computer, and nobody here has confirmed whose it is (workspace_confirm_signer); it claims "pass" from "tool"',
      "chain.rs",
      ["recorded on another computer, and nobody here has confirmed whose it is"],
      "别的电脑签的，还没确认是谁",
    ],
    [
      "recorded with another key (on another computer, or before …), which this computer cannot check",
      "chain.rs",
      ["recorded with another key"],
      "用别的密钥记的，这台电脑核不了",
    ],
    [
      "written by a newer NextEDA; update NextEDA to use it",
      "chain.rs",
      ["written by a newer NextEDA"],
      "由更新的 NextEDA 写的，升级后才能用",
    ],
    [
      "not written by NextEDA, or changed since",
      "chain.rs",
      ["not written by NextEDA, or changed since"],
      "不是 NextEDA 写的，或者写完又被改过",
    ],
  ];

  it.each(said)("宿主说「%s」：翻成人话，而且宿主现在还是这么说", (reason, file, parts, shown) => {
    expect(staleReason(reason)).toBe(shown);
    const host = readFileSync(new URL(`../../../../../crates/host/src/${file}`, import.meta.url), "utf8");
    for (const part of parts) expect(host).toContain(part);
  });

  it("记录对不上：被动过的才告警，只是核不了的不告警；认不出的按告警算", () => {
    const host = readFileSync(new URL("../../../../../crates/host/src/chain.rs", import.meta.url), "utf8");
    expect(host).toContain("not counted: ");
    expect(logProblem("line 3 not counted: not written by NextEDA, or changed since")).toEqual({
      bad: true,
      unconfirmed: false,
      text: "旧记录第 3 行不算数：不是 NextEDA 写的，或者写完又被改过",
    });
    expect(
      logProblem(
        "lines 1, 2, 3 and 4 more not counted: written by a newer NextEDA; update NextEDA to use it",
      ),
    ).toEqual({
      bad: false,
      unconfirmed: false,
      text: "旧记录第 1、2、3 行和另外 4 行不算数：由更新的 NextEDA 写的，升级后才能用",
    });
    expect(
      logProblem(
        "not counted: 0a1b, 2c3d: recorded on another computer, and nobody here has confirmed whose it is (x)",
      ),
    ).toMatchObject({ bad: false, unconfirmed: true });
    expect(logProblem("not counted: 0a1b: not written by NextEDA, or changed since").bad).toBe(true);
    expect(logProblem("an earlier log here had 9 lines; its folder was removed")).toEqual({
      bad: true,
      unconfirmed: false,
      text: "证据记录对不上：an earlier log here had 9 lines; its folder was removed",
    });
  });

  it("需求六种状态：只有满足的画成通过，不满足的画成有问题", () => {
    const marks = (["passed", "failed", "outdated", "open", "unchecked", "ambiguous"] as const).map(
      (s) => requirementState(s).mark,
    );
    expect(marks).toEqual(["pass", "fail", "none", "none", "none", "none"]);
  });

  it("涉及的东西和复核写成人话", () => {
    expect(["req:R-1", "decision:D-2", "part:R5", "datasheet:0123456789", "odd"].map(objectLabel)).toEqual([
      "需求 R-1",
      "取舍 D-2",
      "R5",
      "手册 01234567",
      "odd",
    ]);
    expect(reviewLabel({ independent: true, outcome: "issues_found", model: "m" })).toBe(
      "另一个助手独立复核（m）：发现了问题",
    );
    expect(reviewLabel({ independent: false, outcome: "incomplete", model: "" })).toBe("复核：没看完");
  });

  it("宿主担保不了的「通过」不画成通过；被改过的画成有问题", () => {
    const pass = { verdict: "pass", stale: false };
    expect(evidenceMark({ ...pass, integrity: "sound" })).toBe("pass");
    expect(evidenceMark({ ...pass, integrity: "beforeMarks" })).toBe("pass");
    for (const integrity of ["unconfirmed", "otherKey", "newer"] as const) {
      expect(evidenceMark({ ...pass, integrity })).toBe("none");
      // 别人签的「不通过」也不算数，宿主没拿它当结论
      expect(evidenceMark({ ...pass, verdict: "fail", integrity })).toBe("none");
    }
    expect(evidenceMark({ ...pass, stale: true, integrity: "altered" })).toBe("fail");
    expect(evidenceMark({ ...pass, sourceUnverified: true })).toBe("none");
    expect(evidenceMark({ verdict: "fail", stale: false, sourceUnverified: true })).toBe("fail");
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
