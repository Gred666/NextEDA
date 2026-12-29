import { describe, expect, it } from "vitest";
import {
  buildRecheckPrompt,
  evidenceMark,
  handoverLabel,
  hostLabel,
  hostView,
  integrityWarning,
  modeLabel,
  originalsWarning,
  reviewLabel,
  rtmMark,
  rtmStatusLabel,
  signatureLabel,
  signerTrustLabel,
  sourceLabel,
  staleReason,
} from "./labels";

describe("看板的人话", () => {
  it("六级证据来源都有中文名，没见过的原样给", () => {
    expect(["measurement", "tool", "datasheet", "user", "inference", "unverified"].map(sourceLabel)).toEqual([
      "用仪器或实物量过",
      "检查程序跑出来的",
      "对照器件手册原页核的",
      "你确认过",
      "AI 推断的，没有实际核过",
      "还没有人核过",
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
    expect(staleReason("artifact changed: out/gerber.zip")).toBe("产物变了 out/gerber.zip");
    expect(staleReason("artifact missing: out/bom.csv")).toBe("产物缺失 out/bom.csv");
    expect(staleReason("slice source changed; re-export needed: board.eprj3")).toBe(
      "源文件已改，需重新切分导出 board.eprj3",
    );
    expect(staleReason("slice removed: board.eprj3:bom")).toBe("切分项已移除 board.eprj3:bom");
    expect(staleReason("slice changed: F.Cu")).toBe("切分内容变了 F.Cu");
    expect(staleReason("requirement R-2 changed: voltage updated")).toBe("需求 R-2 的内容改了");
    expect(staleReason("decision D-1 changed")).toBe("决策 D-1 的内容改了");
    expect(staleReason("tampered DSSE envelope")).toBe("签名或内容校验失败");
    expect(staleReason("something else")).toBe("something else");
  });

  it("失效、篡改、存在反驳或来源未核验的证据绝不能读成通过", () => {
    expect(evidenceMark({ verdict: "pass", stale: false })).toBe("pass");
    expect(evidenceMark({ verdict: "pass", stale: true })).toBe("none");
    expect(evidenceMark({ verdict: "pass", stale: false, sourceUnverified: true })).toBe("none");
    expect(evidenceMark({ verdict: "fail", stale: false, sourceUnverified: true })).toBe("fail");
    expect(evidenceMark({ verdict: "pass", stale: false, integrity: "altered" })).toBe("fail");
    expect(evidenceMark({ verdict: "pass", stale: false, signerTrust: "tampered" })).toBe("fail");
    expect(evidenceMark({ verdict: "pass", stale: false, openDefeaters: ["deadbeef"] })).toBe("fail");
    expect(evidenceMark({ verdict: "fail", stale: false })).toBe("fail");
    expect(evidenceMark({ verdict: "unverified", stale: false })).toBe("none");
    expect(signatureLabel("unsigned-local")).toBe("本机自带，未签名");
    expect(signatureLabel("unsigned")).toBe("未签名");
    expect(signatureLabel("something-new")).toBe("签名状态未知"); // 不把没见过的英文原样给人看
  });

  it("DAG 签名信任、RTM、独立评审与原始文件告警均翻译为中文人话", () => {
    expect(signerTrustLabel("verifiedLocal")).toContain("本机");
    expect(signerTrustLabel("verifiedTrustedPeer")).toContain("可信协作者");
    expect(signerTrustLabel("verifiedExternalKey")).toContain("其他设备");
    expect(signerTrustLabel("tampered")).toContain("不可信");
    expect(integrityWarning("sound")).toBeNull();
    expect(integrityWarning("altered")).toContain("不可信");
    expect(rtmStatusLabel("verified")).toBe("已验证");
    expect(rtmStatusLabel("defeated")).toBe("存在反驳");
    expect(rtmMark("verified")).toBe("pass");
    expect(rtmMark("defeated")).toBe("fail");
    expect(rtmMark("stale")).toBe("none");
    expect(rtmMark("unverified")).toBe("none");
    expect(reviewLabel({ role: "reviewer", model: "claude", independent: true, outcome: "no_issues" })).toBe(
      "独立评审（reviewer / claude）：未发现问题",
    );
    expect(originalsWarning({ state: "kept", missing: [], changed: [] })).toBeNull();
    expect(originalsWarning({ state: "missing", missing: ["a.json"], changed: [] })).toContain("a.json");
    const prompt = buildRecheckPrompt([
      {
        depth: 0,
        pluginId: "nexteda.eda-jlceda",
        tool: "jlceda_export_production",
        staleInputs: ["hardware/board.eprj3"],
        affectedClaims: ["c1"],
      },
      {
        depth: 1,
        pluginId: "nexteda.mfg-check",
        tool: "mfg_cross_check",
        staleInputs: [],
        affectedClaims: ["c1", "c2"],
      },
    ]);
    expect(prompt).toContain("1. jlceda_export_production（变更输入：hardware/board.eprj3）");
    expect(prompt).toContain("2. mfg_cross_check");
    expect(prompt).toContain("supersedes");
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
