// 经验库写入的确认正文是宿主生成的原文（`crates/host/src/experience.rs` 的 `record_prompt`、`plan_revoke`）。
// 这里只按行排版、按开头几个字起标题，一个字不删不改：用户同意的就是这份原文。认不出的开头不猜。

const HEADER = "NextEDA 宿主请求确认：";
const TAIL = "同意后宿主会重新核对";

export interface HostList {
  title: string;
  approve: string;
  /** 开头那句去掉固定前缀 */
  lead: string;
  /** 一条一项；缩进更深的行挂在它上面那一项下面 */
  items: { text: string; sub: string[] }[];
  /** 结尾「同意后宿主会重新核对」那句：不是要记的内容，单独写 */
  note?: string;
}

function headline(rest: string, lines: string[]): { title: string; approve: string } | undefined {
  if (rest.startsWith("写入本机经验库")) return { title: "记进经验库", approve: "记进去" };
  if (rest.startsWith("从本机经验库撤下")) {
    const records = lines.some((l) => l.startsWith("作废器件记录"));
    const preferences = lines.some((l) => /^\s*删除偏好 /.test(l));
    if (records && !preferences) return { title: "作废经验库记录", approve: "作废" };
    if (preferences && !records) return { title: "删除记住的偏好", approve: "删除" };
    return { title: "撤下经验库里的内容", approve: "撤下" };
  }
  if (rest.startsWith("把本机经验库导出备份")) return { title: "导出经验库备份", approve: "导出" };
  return undefined;
}

/** 认得出才返回；返回 undefined 时界面按中性的「需要你确认」显示原文 */
export function experienceList(action: string, summary: string): HostList | undefined {
  if (action !== "experience_write") return undefined;
  const [first = "", ...rest] = summary.split("\n").filter((line) => line.trim() !== "");
  if (!first.startsWith(HEADER)) return undefined;
  const lead = first.slice(HEADER.length);
  const head = headline(lead, rest);
  if (!head) return undefined;
  const items: HostList["items"] = [];
  const note = rest.at(-1)?.startsWith(TAIL) ? rest.at(-1) : undefined;
  for (const line of note ? rest.slice(0, -1) : rest) {
    const last = items.at(-1);
    if (line.startsWith("   ") && last) last.sub.push(line.trim());
    else items.push({ text: line.trim(), sub: [] });
  }
  return { ...head, lead, items, ...(note ? { note } : {}) };
}
