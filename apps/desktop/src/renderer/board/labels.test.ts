import { describe, expect, it } from "vitest";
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
