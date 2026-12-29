// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardEvidence, BoardRecheckStep } from "../../shared/agent-protocol";
import { Checks } from "./Checks";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

afterEach(() => {
  document.body.innerHTML = "";
});

const evidence: BoardEvidence[] = [
  {
    id: 1,
    subject: "U1 电源电压核对",
    verdict: "pass",
    source: "datasheet",
    reference: "ds-u1",
    stale: false,
    staleReasons: [],
    nodeId: "abcdef1234567890".repeat(4),
    signerTrust: "verifiedLocal",
    dependsOn: ["req:R-1", "slice:board.epro:gerber:F.Cu"],
    filesChangedObjectsUnchanged: ["board.epro"],
    quotes: [{ datasheet: "112233445566", page: 7, text: "Supply voltage: 3.0V to 3.6V" }],
    review: { role: "reviewer", model: "claude", independent: true, outcome: "no_issues" },
    originals: { state: "missing", missing: ["runs/r1/out.json"], changed: [] },
  },
  {
    id: 2,
    subject: "板载 3V3 纹波实测",
    verdict: "pass",
    source: "measurement",
    reference: "bench-1",
    stale: false,
    staleReasons: [],
    signerTrust: "verifiedTrustedPeer",
    instrument: "Rigol DS1054Z",
    reading: "24 mVpp",
    confirmedVia: "desktop",
  },
  {
    id: 3,
    subject: "已被替代的旧结论",
    verdict: "fail",
    source: "tool",
    reference: "old",
    stale: true,
    staleReasons: ["bound file modified: board.epro"],
    superseded: true,
  },
];

describe("检查页交互（溯源详情与历史折叠）", () => {
  it("点击展开按钮原地显示签名信任、手册摘录、评审与缺失原始文件，一次只展开一条；可切换显示已替代历史", () => {
    const host = document.body.appendChild(document.createElement("div"));
    act(() => createRoot(host).render(createElement(Checks, { evidence, runs: [] })));

    expect(host.textContent).not.toContain("Supply voltage: 3.0V to 3.6V");
    expect(host.textContent).not.toContain("已被替代的旧结论");

    const toggle1 = host.querySelector<HTMLButtonElement>('button[aria-label="第 1 条溯源详情"]');
    const toggle2 = host.querySelector<HTMLButtonElement>('button[aria-label="第 2 条溯源详情"]');
    expect(toggle1).not.toBeNull();
    expect(toggle2).not.toBeNull();

    // 展开第一条
    act(() => toggle1?.click());
    expect(toggle1?.getAttribute("aria-expanded")).toBe("true");
    expect(host.textContent).toContain("本机 Ed25519 签名验证");
    expect(host.textContent).toContain("abcdef123456");
    expect(host.textContent).toContain("Supply voltage: 3.0V to 3.6V");
    expect(host.textContent).toContain("独立评审（reviewer / claude）：未发现问题");
    expect(host.textContent).toContain("runs/r1/out.json");
    expect(host.textContent).toContain("req:R-1");
    expect(host.textContent).toContain("早期截断：源文件 board.epro 已改动，但所依赖切分未变");

    // 展开第二条自动收起第一条
    act(() => toggle2?.click());
    expect(toggle1?.getAttribute("aria-expanded")).toBe("false");
    expect(toggle2?.getAttribute("aria-expanded")).toBe("true");
    expect(host.textContent).not.toContain("Supply voltage: 3.0V to 3.6V");
    expect(host.textContent).toContain("可信协作者 Ed25519 签名");
    expect(host.textContent).toContain("Rigol DS1054Z · 24 mVpp");

    // 显示已替代历史
    const archiveBtn = [...host.querySelectorAll("button")].find((b) =>
      b.textContent?.includes("显示已替代历史"),
    );
    expect(archiveBtn).not.toBeUndefined();
    act(() => archiveBtn?.click());
    expect(host.textContent).toContain("已被替代的旧结论");
    expect(host.textContent).toContain("已替代");
  });

  it("点击按序重检按钮按拓扑顺序派发重检指令，离线或忙碌时禁用", () => {
    const steps: BoardRecheckStep[] = [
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
        staleInputs: ["derived:gerber"],
        affectedClaims: ["c1"],
      },
    ];
    const onRecheck = vi.fn();
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    act(() =>
      root.render(
        createElement(Checks, { evidence, runs: [], recheckSteps: steps, onRecheck, recheckDisabled: false }),
      ),
    );
    const btn = [...host.querySelectorAll("button")].find((b) => b.textContent === "按序重检");
    expect(btn).not.toBeUndefined();
    expect(btn?.disabled).toBe(false);
    act(() => btn?.click());
    expect(onRecheck).toHaveBeenCalledTimes(1);
    expect(onRecheck.mock.calls[0]?.[0]).toContain("1. jlceda_export_production");
    expect(onRecheck.mock.calls[0]?.[0]).toContain("2. mfg_cross_check");

    act(() =>
      root.render(
        createElement(Checks, { evidence, runs: [], recheckSteps: steps, onRecheck, recheckDisabled: true }),
      ),
    );
    expect(btn?.disabled).toBe(true);
  });
});
