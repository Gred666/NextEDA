/**
 * 位号：图里真有的器件编号（`R1`、`U2`）。对话里只把图里有的认成链接，
 * 型号里的同样几个字（`ESP32-C3`、`AD1B-R2`）不算。
 */
const DESIGNATOR = /^[A-Za-z]{1,4}\d{1,4}(\.\d+)?$/;
export const isDesignator = (text: string) => DESIGNATOR.test(text);

export type Piece = string | { ref: string };

/** 前面紧挨着字母数字或连字符这类的，是某个型号或网络名的一部分；后面接字母数字、`-X` 的也是 */
const TOKEN = /(?<![A-Za-z0-9_+\-/.])[A-Za-z]{1,4}\d{1,4}(?![A-Za-z0-9_]|[-+][A-Za-z0-9])/g;

export function splitRefs(text: string, known: ReadonlySet<string>): Piece[] {
  if (known.size === 0) return [text];
  const out: Piece[] = [];
  let done = 0;
  for (const match of text.matchAll(TOKEN)) {
    if (!known.has(match[0])) continue;
    if (match.index > done) out.push(text.slice(done, match.index));
    out.push({ ref: match[0] });
    done = match.index + match[0].length;
  }
  if (done < text.length) out.push(text.slice(done));
  return out;
}
