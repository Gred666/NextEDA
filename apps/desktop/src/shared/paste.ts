/** 粘贴的一段内容，给人看的那几样 */
export interface Paste {
  chars: number;
  lines: number;
  /** 开头；短的就是全文 */
  start: string;
}

/** 点开一段粘贴的内容最多看这么多，再长的只看开头：几十万字画出来要卡住窗口 */
const MAX_START_CHARS = 32_000;

export const pasteOf = (text: string): Paste => ({
  chars: text.length,
  // 末尾的换行不算多一行
  lines: text.replace(/\n$/, "").split("\n").length,
  start: text.slice(0, MAX_START_CHARS),
});

export const pasteSize = ({ chars, lines }: Paste): string =>
  `${chars.toLocaleString("zh-CN")} 字${lines > 1 ? `、${lines.toLocaleString("zh-CN")} 行` : ""}`;
