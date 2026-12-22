import { describe, expect, it } from "vitest";
import { cardText } from "./DecisionCard";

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
      "把改动写回你的工程",
    );
  });

  it("不认识的动作退回「类别：动作名」，没有说明句", () => {
    expect(cardText({ category: "external_network_upload", action: "curl https://x" })).toEqual({
      title: "把内容发到外部：curl https://x",
    });
  });
});
