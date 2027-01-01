import { describe, expect, it } from "vitest";
import { cardText, question } from "./DecisionCard";

describe("决策卡的标题", () => {
  it("已知的宿主确认写成要做什么，标题里没有内部动作名", () => {
    for (const action of [
      "workspace_promote_workcopy",
      "workspace_reclaim_from_user",
      "plugins_verify_tool_pins",
      "plugins_set_program",
      "workspace_confirm_signer",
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
    // 删文件夹、git 丢改动和直接写工程的命令同一类：标题对哪一种都得说得通
    expect(cardText({ category: "native_eda_write", action: "rm -rf build" }).title).toBe(
      "可能改动或删掉工程文件：rm -rf build",
    );
  });
});

describe("决定卡问的那一句", () => {
  const promote = {
    category: "native_eda_write" as const,
    action: "workspace_promote_workcopy",
  };

  it("写进工程写成一句问话，别的就是标题", () => {
    expect(question(promote)).toBe("把改动写进你的工程？");
    expect(question({ ...promote, action: "plugins_verify_tool_pins" })).toBe("授权插件的工具");
  });
});

describe("插件的话和没归类的确认", () => {
  it("插件请你确认：写明是谁，话由它自己说，标题里没有工具名", () => {
    const asks = { by: "本机经验库", says: ["记进经验库", "  SHT40"] };
    const card = cardText({ category: "host_confirmation", action: "a_b__c", asks });
    expect(card.title).toBe("插件「本机经验库」请你确认");
    expect(card.lead).toContain("它就不做");
  });

  it("没归类的只说需要你确认，动作名留在技术细节里", () => {
    expect(cardText({ category: "host_confirmation", action: "x_y" })).toEqual({ title: "需要你确认" });
  });
});
