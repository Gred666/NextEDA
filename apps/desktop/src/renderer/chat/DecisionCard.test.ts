import { describe, expect, it } from "vitest";
import { cardText, question } from "./DecisionCard";
import { experienceList } from "./host-confirm";

describe("决策卡的标题", () => {
  it("已知的宿主确认写成要做什么，标题里没有内部动作名", () => {
    for (const action of [
      "workspace_promote_workcopy",
      "workspace_reclaim_from_user",
      "plugins_verify_tool_pins",
      "plugins_set_program",
      "workspace_confirm_signer",
    ]) {
      const { title, lead } = cardText({ category: "native_eda_write", action, summary: "" });
      expect(title, action).not.toMatch(/[a-z]+_[a-z_]+/);
      expect(lead, action).toBeTruthy();
    }
    expect(
      cardText({ category: "native_eda_write", action: "workspace_promote_workcopy", summary: "" }).title,
    ).toBe("把改动写进你的工程");
  });

  it("不认识的动作退回「类别：动作名」，没有说明句", () => {
    expect(cardText({ category: "external_network_upload", action: "curl https://x", summary: "" })).toEqual({
      title: "把内容发到外部：curl https://x",
    });
    // 删文件夹、git 丢改动和直接写工程的命令同一类：标题对哪一种都得说得通
    expect(cardText({ category: "native_eda_write", action: "rm -rf build", summary: "" }).title).toBe(
      "可能改动或删掉工程文件：rm -rf build",
    );
  });
});

describe("决定卡问的那一句", () => {
  const promote = {
    category: "native_eda_write" as const,
    action: "workspace_promote_workcopy",
    summary: "",
  };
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

describe("经验库和没归类的确认", () => {
  const card = (summary: string, action = "experience_write") =>
    cardText({ category: "host_confirmation", action, summary });
  const header = "NextEDA 宿主请求确认：";
  const tail = "同意后宿主会重新核对，与上面不一致就不执行。";
  const record = [
    `${header}写入本机经验库。以后所有项目的选型都会参考，请逐条核对是不是事实。`,
    "1. 器件 Sensirion SHT40-AD1B-R2，封装 DFN-4，购买编号 C2909890 → 等级：手册核对过",
    "   适用条件：3.3 V 供电，I²C",
    "2. 偏好（所有项目）：用 0603 阻容",
    "   你的原话（2026-12-23）：以后阻容都用 0603",
    tail,
  ].join("\n");

  it("写经验库：标题和按钮说清楚，条目一行不丢，缩进行挂在上一条下面", () => {
    expect(card(record)).toMatchObject({ title: "记进经验库", approve: "记进去" });
    const list = experienceList("experience_write", record);
    expect(list?.items.map((i) => [i.text.slice(0, 4), i.sub.length])).toEqual([
      ["1. 器", 1],
      ["2. 偏", 1],
    ]);
    const body = list?.items.flatMap((i) => [i.text, ...i.sub]) ?? [];
    const shown = [header + list?.lead, ...body, list?.note];
    expect(shown).toEqual(record.split("\n").map((l) => l.trim()));

    // 插件确认转发格式（nexteda_experience__experience_write）同样逐行保留且起对标题
    const pluginWrapped = [
      "NextEDA 宿主转达插件确认请求：插件 本机经验库（nexteda.experience）工具 nexteda_experience__experience_write 请求你确认以下操作。",
      "以下文字由插件提供，未经宿主核实，请仔细核对后再决定是否同意：",
      "    | 写入本机经验库。以后所有项目的选型都会参考，请逐条核对是不是事实。",
      "    | 1. 器件 Sensirion SHT40-AD1B-R2，封装 DFN-4，购买编号 C2909890 → 等级：手册核对过",
      "    |    适用条件：3.3 V 供电，I²C",
      "    | 同意后会重新核对，与上面不一致就不执行。",
      "只有点击同意后插件才会继续执行；宿主只向插件返回同意或拒绝，不收集其他输入。",
    ].join("\n");
    expect(card(pluginWrapped, "nexteda_experience__experience_write")).toMatchObject({
      title: "记进经验库",
      approve: "记进去",
    });
    const pList = experienceList("nexteda_experience__experience_write", pluginWrapped);
    expect(pList?.items).toHaveLength(1);
    expect(pList?.items[0]?.sub).toEqual(["适用条件：3.3 V 供电，I²C"]);
    expect(pList?.note).toBe("同意后会重新核对，与上面不一致就不执行。");
    // 宿主多说了一句：不能挑着显示，按原文给人看
    const more = pluginWrapped.replace("\n只有点击同意后", "\n（后面还有内容没有显示）\n只有点击同意后");
    expect(experienceList("nexteda_experience__experience_write", more)).toBeUndefined();
  });

  it("作废记录和删除偏好各有说法，不说成删除文件", () => {
    const revoke = (...lines: string[]) =>
      card([`${header}从本机经验库撤下下面的内容。`, ...lines, tail].join("\n")).title;
    const records = ["作废器件记录（保留但不再给模型看），原因：板子烧了", "  记录 3：SHT40，手册核对过"];
    const preference = "  删除偏好 2（删掉后不可恢复）：用 0603";
    expect(revoke(...records)).toBe("作废经验库记录");
    expect(revoke(preference)).toBe("删除记住的偏好");
    expect(revoke(...records, preference)).toBe("撤下经验库里的内容");
    expect(card(`${header}把本机经验库导出备份（含偏好原话）到 D:\\x。`).title).toBe("导出经验库备份");
  });

  it("认不出的开头、别的工具、没归类的确认都只说「需要你确认」", () => {
    for (const got of [
      card(`${header}做一件新的事。`),
      card("别的话"),
      // 固定前缀不对：后面的字碰巧对上也不认
      card(`${"别".repeat(header.length)}写入本机经验库。`),
      card(record, "some_new_tool"),
      card("m", "host confirmation"),
    ]) {
      expect(got).toEqual({ title: "需要你确认" });
    }
  });
});
