// 确认卡上的「改了什么」：改动是哪个插件做的，就由它自己说；宿主把这些话记在工作副本上，转正时随确认一起给
// （宿主的 `io.nexteda/card`，格式见 docs/插件规范.md）。这里只核对格式、取回改前改后的图。
import type { HostMcpGateway } from "@nexteda/agent-runtime";
import type { DecisionDiff, DecisionRequest, DiffImage } from "../shared/agent-protocol";

/** 一张 PNG 最大解码后字节数；超了不放进卡片（卡片经 MessagePort 发给界面，每次页面重载还会重发） */
export const MAX_IMAGE_BYTES = 1_500_000;
/** SVG 放宽：图纸画布要内联它，实测嘉立创导出图每个器件约 6 KB，上千器件的单页图有 6 MB 多 */
export const MAX_SVG_BYTES = 8_000_000;
/** 取图的总时限：宿主不回应时卡片照出，只是没有图 */
const IMAGE_TIMEOUT_MS = 4000;

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const strings = (v: unknown): string[] =>
  Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];

type Reader = Pick<HostMcpGateway, "readResourceContents">;

/** 确认里带着改动说明就排成卡，别的确认返回 undefined */
export async function diffOf(card: unknown, host: Reader | undefined): Promise<DecisionDiff | undefined> {
  if (!isObject(card) || !Array.isArray(card.told)) return undefined;
  const told = card.told.filter(isObject);
  const pictures = {
    before: told.find((one) => one.before)?.before,
    after: told.findLast((one) => one.after)?.after,
  };
  const fetched = await fetchImages(host, pictures);
  return {
    changes: told.map((one) => ({
      by: String(one.by),
      lines: strings(one.lines),
      notes: strings(one.notes),
    })),
    now: strings(told.at(-1)?.now),
    untold: strings(card.untold),
    ...fetched,
  };
}

async function fetchImages(
  host: Reader | undefined,
  wanted: { before: unknown; after: unknown },
): Promise<Pick<DecisionDiff, "before" | "after" | "missing">> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<{ reason: string }>((resolve) => {
    timer = setTimeout(() => resolve({ reason: "宿主 4 秒内没有回应" }), IMAGE_TIMEOUT_MS);
  });
  const load = async (uri: unknown) => {
    if (typeof uri !== "string") return undefined;
    const read = loadImage(host, uri).catch((err: unknown) => ({
      reason: err instanceof Error ? err.message : String(err),
    }));
    return Promise.race([read, timeout]);
  };
  const [before, after] = await Promise.all([load(wanted.before), load(wanted.after)]);
  clearTimeout(timer);
  const why = (side: string, got: typeof before) =>
    got && "reason" in got ? [`没有${side}的图：${got.reason}`] : [];
  return {
    ...(before && "image" in before ? { before: before.image } : {}),
    ...(after && "image" in after ? { after: after.image } : {}),
    missing: [...why("改前", before), ...why("改后", after)],
  };
}

/** 宿主给的 `resources/read` 内容读成一张图；格式不对或太大返回原因 */
async function loadImage(
  host: Reader | undefined,
  uri: string,
): Promise<{ image: DiffImage } | { reason: string }> {
  if (!host?.readResourceContents) return { reason: "宿主连接不支持读二进制资源" };
  const contents = await host.readResourceContents(uri);
  const svg = uri.endsWith(".svg");
  const bytes = svg ? Buffer.from(contents.text ?? "", "utf8") : Buffer.from(contents.blob ?? "", "base64");
  if (bytes.length === 0) return { reason: "文件是空的" };
  if (bytes.length > (svg ? MAX_SVG_BYTES : MAX_IMAGE_BYTES)) {
    return { reason: `文件有 ${(bytes.length / 1_000_000).toFixed(1)} MB，太大，没放进卡片` };
  }
  if (svg ? !/<svg[\s>]/.test(bytes.subarray(0, 4096).toString("utf8")) : !isPng(bytes)) {
    return { reason: "文件内容不是它声称的图片格式" };
  }
  return {
    image: { name: uri, mime: svg ? "image/svg+xml" : "image/png", data: bytes.toString("base64") },
  };
}

const isPng = (bytes: Buffer) =>
  bytes.length > 8 &&
  bytes.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));

/** 宿主的确认带来的、卡上除原文外还画的；经运行时的 `attachment` 原样带过来 */
export type CardParts = Pick<DecisionRequest, "diff" | "asks">;

/** 插件请人确认：谁说的、说了什么。宿主已经把控制字符换掉了 */
export function askedBy(card: unknown): DecisionRequest["asks"] {
  if (!isObject(card) || card.kind !== "pluginConfirm") return undefined;
  const says = strings(card.says).filter((line) => line.trim());
  return says.length > 0 ? { by: String(card.pluginName), says } : undefined;
}
