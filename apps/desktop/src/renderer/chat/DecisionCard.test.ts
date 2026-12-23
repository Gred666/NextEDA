import { describe, expect, it } from "vitest";
import { cardText, question } from "./DecisionCard";

describe("决策卡的标题", () => {
  it("已知的宿主确认写成要做什么，标题里没有内部动作名", () => {
    for (const action of [
      "workspace_promote_workcopy",
      "workspace_reclaim_from_user",
      "plugins_verify_tool_pins",
    ]) {
      const { title, lead } = cardText({ category: "native_eda_write", action });
      expect(title, action).not.toMatch(/[a-z]+_[a-z_]+/);
      expect(lead, action).toBeTruthy();
    }
    expect(cardText({ category: "native_eda_write", action: "workspace_promote_workcopy" }).title).toBe(
      "把改动写进你的工程",
    );
  });

  it("不认识的动作退回「类别：动作名」，没有说明句", () => {
    expect(cardText({ category: "external_network_upload", action: "curl https://x" })).toEqual({
      title: "把内容发到外部：curl https://x",
    });
  });
});

describe("决定卡问的那一句", () => {
  const promote = { category: "native_eda_write" as const, action: "workspace_promote_workcopy" };
  const diff = (lines: string[]) => ({
    applies: 1,
    unchanged: false,
    sections: [{ title: "器件", lines }],
    notes: [],
  });

  it("列得全时说几处；没有清单或列不全时不报数", () => {
    expect(question({ ...promote, diff: diff(["新增器件：R1", "删除器件：C2"]) })).toBe(
      "把这 2 处改动写进你的工程？",
    );
    expect(question(promote)).toBe("把改动写进你的工程？");
    const cut = diff(["改了器件 U1：x 1 → 2", "另有 3 个器件有改动，未逐个列出"]);
    expect(question({ ...promote, diff: cut })).toBe("把改动写进你的工程？");
    const lumped = {
      ...diff([]),
      sections: [{ title: "PCB", lines: ["画了 34 条走线：GND"], lumped: true }],
    };
    expect(question({ ...promote, diff: lumped })).toBe("把改动写进你的工程？");
  });
});
