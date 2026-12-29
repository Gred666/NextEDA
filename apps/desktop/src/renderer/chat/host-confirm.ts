// 经验库写入的确认正文由经验库插件生成、经宿主转发（`plugins/experience-library/src/store.rs`）。
// 这里只按行排版、按开头几个字起标题，一个字不删不改：用户同意的就是这份原文。认不出的开头不猜。

const HEADER = "NextEDA 宿主请求确认：";
const PLUGIN_HEADER = "NextEDA 宿主转达插件确认请求：";
const PLUGIN_QUOTE = "    | ";
/** 宿主在插件的话前后各加的那一句 */
const PLUGIN_FRAME = ["以下文字由插件提供", "只有点击同意后插件才会继续执行"];
const HOST_TAIL = "同意后宿主会重新核对";
const PLUGIN_TAIL = "同意后会重新核对";

export interface HostList {
  title: string;
  approve: string;
  /** 开头那句去掉固定前缀 */
  lead: string;
  /** 一条一项；缩进更深的行挂在它上面那一项下面 */
  items: { text: string; sub: string[] }[];
  /** 结尾复核提示那句：不是要记的内容，单独写 */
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
  if (action !== "experience_write" && action !== "nexteda_experience__experience_write") {
    return undefined;
  }
  const rawLines = summary.split("\n").filter((line) => line.trim() !== "");
  const first = rawLines[0] ?? "";
  let lead: string;
  let rest: string[];
  if (first.startsWith(HEADER)) {
    lead = first.slice(HEADER.length);
    rest = rawLines.slice(1);
  } else if (first.startsWith(PLUGIN_HEADER)) {
    const said = rawLines.slice(1).filter((line) => !PLUGIN_FRAME.some((known) => line.startsWith(known)));
    // 宿主还说了别的：不挑着显示，交给原文
    if (said.some((line) => !line.startsWith(PLUGIN_QUOTE))) return undefined;
    const quoted = said.map((line) => line.slice(PLUGIN_QUOTE.length));
    const [qFirst = "", ...qRest] = quoted;
    if (!qFirst) return undefined;
    lead = qFirst;
    rest = qRest;
  } else {
    return undefined;
  }
  const head = headline(lead, rest);
  if (!head) return undefined;
  const items: HostList["items"] = [];
  const lastLine = rest.at(-1);
  const note = lastLine?.startsWith(HOST_TAIL) || lastLine?.startsWith(PLUGIN_TAIL) ? lastLine : undefined;
  for (const line of note ? rest.slice(0, -1) : rest) {
    const last = items.at(-1);
    if (line.startsWith("   ") && last) last.sub.push(line.trim());
    else items.push({ text: line.trim(), sub: [] });
  }
  return { ...head, lead, items, ...(note ? { note } : {}) };
}
