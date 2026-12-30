// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardEvidence, BoardSnapshot } from "../../shared/agent-protocol";
import { Checks } from "./Checks";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
afterEach(() => {
  document.body.innerHTML = "";
});

const e = (over: Partial<BoardEvidence>): BoardEvidence => ({
  id: 1,
  key: "k1",
  subject: "供电核对",
  verdict: "pass",
  source: "tool",
  reference: "",
  stale: false,
  staleReasons: [],
  ...over,
});
const mount = (board: Partial<BoardSnapshot>, onRedo?: () => void) => {
  const host = document.body.appendChild(document.createElement("div"));
  const all = { evidence: [], requirements: [], logProblems: [], ...board };
  act(() => createRoot(host).render(createElement(Checks, { board: all, runs: [], onRedo })));
  return host;
};
const button = (host: HTMLElement, text: string) =>
  [...host.querySelectorAll("button")].find((b) => (b.ariaLabel ?? b.textContent ?? "").includes(text));

describe("检查页：结论", () => {
  it("没确认的签名写明不算数和怎么办，顶上不再重复说一遍", () => {
    const why = "recorded on another computer, and nobody here has confirmed whose it is (x)";
    const host = mount({
      evidence: [
        e({ integrity: "unconfirmed", stale: true, staleReasons: [why], signer: { keyId: "ab12-cd34" } }),
      ],
      logProblems: [`not counted: 0a1b: ${why}`],
    });
    expect(host.textContent).toContain("先不算数。密钥编号 ab12-cd34");
    expect(host.querySelector('[role="alert"]')).toBeNull();
    expect(host.textContent?.match(/还没确认是谁/g)).toHaveLength(1);
  });

  it("记录被动过才告警；更新的版本写的只说明一句", () => {
    const altered = mount({ logProblems: ["line 2 not counted: not written by NextEDA, or changed since"] });
    expect(altered.querySelector('[role="alert"]')?.textContent).toContain("旧记录第 2 行不算数");
    const newer = mount({ logProblems: ["line 2 not counted: written by a newer NextEDA; update it"] });
    expect(newer.querySelector('[role="alert"]')).toBeNull();
    expect(newer.textContent).toContain("升级后才能用");
  });

  it("已经代替、作废的先收着，点开才看，写明为什么", () => {
    const host = mount({
      evidence: [
        e({}),
        e({ key: "k0", id: 0, subject: "旧的那条", archived: "#1 took its place", stale: true }),
      ],
    });
    expect(host.textContent).not.toContain("旧的那条");
    act(() => button(host, "已经代替或作废的 1 条")?.click());
    expect(host.textContent).toContain("旧的那条");
    expect(host.textContent).toContain("你定了以第 1 条为准");
  });

  it("依据点开才看，一次只开一条；没有可看的就没有按钮", () => {
    const host = mount({
      evidence: [
        e({ key: "a", id: 1, quotes: [{ page: 7, text: "3.0V to 3.6V" }], dependsOn: ["req:R-1"] }),
        // 两台电脑可以各有一条 1 号：点一条不能连着开另一条
        e({ key: "b", id: 1, instrument: "DS1054Z", reading: "24 mVpp" }),
        e({ key: "c", id: 3 }),
      ],
    });
    const toggles = [...host.querySelectorAll<HTMLButtonElement>("button[aria-expanded]")];
    expect(toggles).toHaveLength(2);
    expect(host.textContent).not.toContain("3.0V");
    act(() => toggles[0]?.click());
    expect(host.textContent).toContain("手册第 7 页原文：3.0V to 3.6V");
    expect(host.textContent).toContain("关系到：需求 R-1");
    expect(host.textContent).not.toContain("DS1054Z");
    act(() => toggles[1]?.click());
    expect(host.textContent).toContain("实测：DS1054Z，24 mVpp");
    expect(host.textContent).not.toContain("3.0V");
  });

  it("有过期的才给「重做」；助手没空时不给；只有作废的过期了也不给", () => {
    const onRedo = vi.fn();
    const stale = e({ stale: true, staleReasons: ["bound file modified: a.txt"] });
    const host = mount({ evidence: [stale] }, onRedo);
    act(() => button(host, "重做过期的检查")?.click());
    expect(onRedo).toHaveBeenCalledTimes(1);
    expect(button(mount({ evidence: [stale] }), "重做")).toBeUndefined();
    expect(button(mount({ evidence: [e({})] }, onRedo), "重做")).toBeUndefined();
    const old = { ...stale, archived: "work copy r was discarded" };
    expect(button(mount({ evidence: [old] }, onRedo), "重做")).toBeUndefined();
  });

  it("需求写状态和是哪几条结论说的", () => {
    const host = mount({
      requirements: [
        { number: "R-1", title: "输入 5V", state: "passed", evidenceIds: [2, 4] },
        { number: "R-2", title: "能过 EMC", state: "unchecked", evidenceIds: [] },
        { number: "R-3", title: "纹波", state: "failed", evidenceIds: [5, 6], disputed: true },
      ],
    });
    expect(host.textContent).toContain("1 条满足，1 条不满足，1 条还没查清");
    expect(host.textContent).toContain("R-1 输入 5V满足（第 2、4 条）");
    expect(host.textContent).toContain("R-2 能过 EMC还没有人查过");
    expect(host.textContent).toContain("R-3 纹波不满足，有分歧，也有检查说满足（第 5、6 条）");
  });
});
