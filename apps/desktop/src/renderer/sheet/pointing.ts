/**
 * 用户在图上指着哪几个器件，写成一句中文附在发出的话后面。写成文字而不是另开字段：用户看得见发出去了什么，
 * 重开对话照样在。图上的字来自工程文件，按不可信处理。
 */
import type { PartFact } from "../../shared/agent-protocol";
import type { DecisionState } from "../chat/chat-state";
import type { PinNet } from "./nets";

export interface PointedPart {
  ref: string;
  value?: string;
  supplierPart?: string;
  pins: PinNet[];
}

export interface Pointing {
  parts: PointedPart[];
  /** 图和工程可能对不上时的一句话 */
  caveat: string | undefined;
}

/** 图上的引脚和网络可能和工程里的不一样时，要在那一句里说明 */
export function caveatOf(
  side: "before" | "after",
  state: DecisionState,
  outdated: boolean | undefined,
): string | undefined {
  const unwritten = "看的是没写进工程的改后图";
  // 不同意之后工程还是改前那样，看改前图就是看工程
  const before = state === "declined" ? "" : "看的是改前图";
  const after = {
    pending: "看的是还没同意的改后图",
    approved: "",
    declined: unwritten,
    expired: unwritten,
  }[state];
  const said = [side === "before" ? before : after, outdated ? "图可能不是最新" : ""];
  return said.filter(Boolean).join("，") || undefined;
}

/** 料号来自助手读到的器件表；读过之后工程又改过，旧料号不能再说 */
export function withSupplierParts(
  pointing: Pointing,
  read: { list: Readonly<Record<string, PartFact>>; edited?: true } | null,
): Pointing {
  const parts = pointing.parts.map((part) => {
    const supplierPart = read?.edited ? undefined : read?.list[part.ref]?.supplierPart;
    return supplierPart ? { ...part, supplierPart } : part;
  });
  return { ...pointing, parts };
}

/** 这么多个以内连引脚一起说 */
export const NAMED_PINS = 3;
const NAMED_PARTS = 8;
const CLIP = 40;

/** 一行、没有控制和方向字符；全角括号换成半角，合不上外面那一对 */
function clean(text: string): string {
  const flat = text
    .replace(/[\s\p{Zl}\p{Zp}]+/gu, " ")
    .replace(/[\p{Cc}\p{Cf}]/gu, "")
    .replace(/（/g, "(")
    .replace(/）/g, ")")
    .trim();
  const chars = [...flat];
  return chars.length > CLIP ? `${chars.slice(0, CLIP).join("")}…` : flat;
}

const titled = (part: PointedPart, between: string) =>
  [part.ref, part.value, part.supplierPart]
    .map((t) => (t ? clean(t) : ""))
    .filter(Boolean)
    .join(between);

function pinText(pins: readonly PinNet[]): string {
  const byNet = new Map<string, string[]>();
  const plain: string[] = [];
  for (const pin of pins) {
    const net = pin.open ? "悬空" : pin.net && clean(pin.net);
    if (!net) continue;
    const no = pin.no ? clean(pin.no) : "";
    if (!no) plain.push(net);
    else byNet.set(net, [...(byNet.get(net) ?? []), no]);
  }
  const said = [...byNet].map(([net, numbers]) => `${numbers.join("、")} 脚 ${net}`);
  // 图上没写引脚号的：只说接了哪些，不编号
  if (plain.length > 0) {
    const unique = [...new Set(plain)];
    const nets = unique.join("、");
    const two = pins.length === 2;
    const who = !two ? "有脚接" : plain.length === 1 ? "一脚接" : unique.length === 1 ? "两脚都接" : "两脚接";
    said.push(`${who} ${nets}`);
  }
  return said.join("，");
}

export function pointingLine(pointing: Pointing | null): string | undefined {
  if (!pointing || pointing.parts.length === 0) return undefined;
  const { parts, caveat } = pointing;
  const body =
    parts.length <= NAMED_PINS
      ? parts
          .map((p) => [titled(p, "，"), pinText(p.pins)].filter(Boolean).join("；"))
          .filter(Boolean)
          .join("。")
      : parts
          .slice(0, NAMED_PARTS)
          .map((p) => titled({ ...p, supplierPart: undefined }, " "))
          .filter(Boolean)
          .join("、") + (parts.length > NAMED_PARTS ? ` 等共 ${parts.length} 个` : "");
  if (!body) return undefined;
  return `（图上选中：${[body, caveat].filter(Boolean).join("；")}）`;
}

/** 输入框上那一行的短名字 */
export function pointingName({ parts }: Pointing): string {
  const [first] = parts;
  if (!first) return "";
  if (parts.length === 1) {
    const label = titled({ ...first, supplierPart: undefined }, " ");
    return label ? `选中 ${label}` : "";
  }
  const ref = clean(first.ref);
  return ref ? `选中 ${ref} 等 ${parts.length} 个` : `选中 ${parts.length} 个器件`;
}
