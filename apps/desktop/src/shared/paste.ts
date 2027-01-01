/** 粘贴的一段内容，给人看的那几样 */
export interface Paste {
  chars: number;
  lines: number;
  /** 开头；短的就是全文 */
  start: string;
}

// JSON 转义最坏 6 字节一个字（控制字符写成 \u00XX），100 万字转义后约 6 MB，仍在会话单行上限 16 MiB（session.ts 的
// MAX_LINE_BYTES）之内；正常对话远小于此
/** 一句话的上限，连粘贴的一起算 */
export const MAX_INPUT_CHARS = 1_000_000;

/** 点开一段粘贴的内容最多看这么多，再长的只看开头：几十万字画出来要卡住窗口 */
const MAX_START_CHARS = 32_000;

export const pasteOf = (text: string): Paste => ({
  chars: text.length,
  // 末尾的换行不算多一行
  lines: text.replace(/\n$/, "").split("\n").length,
  start: text.slice(0, MAX_START_CHARS),
});

/** 运行时记下的一段：没存进项目的（只读项目），它的 `start` 是全文 */
export const shownPaste = (paste: Paste): Paste => ({
  ...paste,
  start: paste.start.slice(0, MAX_START_CHARS),
});

export const pasteSize = ({ chars, lines }: Paste): string =>
  `${chars.toLocaleString("zh-CN")} 字${lines > 1 ? `、${lines.toLocaleString("zh-CN")} 行` : ""}`;
