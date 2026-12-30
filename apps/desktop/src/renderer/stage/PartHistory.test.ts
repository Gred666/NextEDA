import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { PartHistory } from "./PartHistory";

type Props = Parameters<typeof PartHistory>[0];
const html = (over: Partial<Props>) =>
  renderToStaticMarkup(
    createElement(PartHistory, {
      known: true,
      selection: undefined,
      experience: undefined,
      stale: false,
      offline: false,
      onAuthorize: () => {},
      ...over,
    }),
  );

describe("一颗料的选型和经验", () => {
  it("没有料号和型号：说查不了，不装作查过", () => {
    const out = html({ known: false });
    expect(out).toContain("查不了");
    expect(out).not.toContain("经验库里没有");
  });

  it("没跑过、还在查、没有记录、没查成，各说各的", () => {
    expect(html({})).toContain("没跑过这颗料的选型检查");
    expect(html({})).toContain("正在查");
    expect(html({ experience: { records: [] } })).toContain("经验库里没有这颗料的记录");
    const failed = html({ experience: { error: "unknown tool" } });
    // 原话是英文：说人话，原话收在技术细节里
    expect(failed).toContain("经验库没查成：出了没有料到的错");
    expect(failed).toContain("<pre>unknown tool</pre>");
    expect(failed).not.toContain("经验库里没有");
  });

  it("插件没授权：说清楚怎么办，不说成出错", () => {
    const out = html({ experience: { error: "plugin tools are not pinned", unauthorized: true } });
    expect(out).toContain("授权经验库</button>");
    expect(out).not.toContain("没查成");
  });

  it("助手没在运行：不装作在查", () => {
    const out = html({ offline: true });
    expect(out).toContain("现在查不了");
    expect(out).not.toContain("正在查");
  });

  it("五关写过、未验证、不过和原因；记录写等级、条件和证据", () => {
    const out = html({
      stale: true,
      selection: {
        role: "传感器",
        gates: [
          { gate: "identity", status: "pass", reasons: [] },
          { gate: "supply", status: "unverified", reasons: ["没查过库存"] },
          { gate: "fit", status: "fail", reasons: ["3 脚对不上"] },
        ],
      },
      experience: {
        records: [
          {
            mpn: "X",
            level: "problem",
            conditions: "3.3 V",
            details: [{ label: "原因", value: "受潮" }],
          },
        ],
      },
    });
    for (const text of [
      "料号是真的：过",
      "买得到：未验证",
      "没查过库存",
      "装得上：不过",
      "3 脚对不上",
      "助手退出前跑的",
      "有问题",
      "适用条件：3.3 V",
      "原因：受潮",
    ])
      expect(out).toContain(text);
  });
});
