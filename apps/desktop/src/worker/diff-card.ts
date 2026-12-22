// 转正决策卡上的「改了什么」（#229 PR E）。
//
// 数据来源：嘉立创改图工具（`jlceda_apply_changes`、`jlceda_apply_schematic`）的结果里有 `semanticDiff`，以及改前、改后渲染图在运行目录里的相对路径；
// 宿主把运行目录里的文件用 `nexteda://run/<插件>/<运行>/<路径>` 的资源读给我们（图从宿主资源读，不外连、不放宽 CSP）。
// 转正是宿主另一次工具调用（`workspace_promote_workcopy`），要等人在卡上同意；这里把这个工作副本经过的改图记下来，
// 宿主问人的时候附在卡上。没有记录、没有图、图读不到或太大，都在 `notes` 里照实说。
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import type { DecisionDiff, DiffImage, DiffSection } from "../shared/agent-protocol";

/** 官方嘉立创插件的改图工具（宿主给插件工具加的前缀是插件 id 的下划线写法）。只认它：别的插件的同名工具不能往卡上写 Diff */
export const APPLY_TOOL = "nexteda_eda_jlceda__jlceda_apply_changes";
export const DRAW_SCHEMATIC_TOOL = "nexteda_eda_jlceda__jlceda_apply_schematic";
const EDIT_TOOLS: ReadonlySet<string> = new Set([APPLY_TOOL, DRAW_SCHEMATIC_TOOL]);
export const PROMOTE_TOOL = "workspace_promote_workcopy";

/** 一张 PNG 最大解码后字节数；超了不放进卡片（卡片经 MessagePort 发给界面，每次页面重载还会重发） */
export const MAX_IMAGE_BYTES = 1_500_000;
/** SVG 放宽：图纸画布要内联它，实测嘉立创导出图每个器件约 6 KB，上千器件的单页图有 6 MB 多 */
export const MAX_SVG_BYTES = 8_000_000;
/** 每类最多列几个名字，再多写「等共 N 个」 */
const MAX_NAMES = 12;
/** 一个工作副本最多记几次改图 */
const MAX_APPLIES = 8;
/** 取图的总时限：宿主不回应时卡片照出，只是没有图 */
const IMAGE_TIMEOUT_MS = 4000;

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const strings = (v: unknown): string[] =>
  Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
const records = (v: unknown): Json[] => (Array.isArray(v) ? v.filter(isObject) : []);

interface ApplyRecord {
  diff: Json;
  /** 渲染图的运行目录相对路径 */
  before?: string;
  after?: string;
  /** `nexteda://run/<插件>/<运行>/`，从宿主的资源链接里取 */
  runPrefix?: string;
  warning?: string;
}

/** 工作副本的目录名：`.nexteda/workcopy/<runId>/…`（Windows 的反斜杠也认） */
export function workcopyRunId(manifestPath: unknown): string | undefined {
  if (typeof manifestPath !== "string") return undefined;
  const match = /(?:^|\/)\.nexteda\/workcopy\/([^/]+)\//.exec(manifestPath.replaceAll("\\", "/"));
  return match?.[1];
}

/** 运行目录里的相对路径：只放行普通的、不含 `..` 的相对路径 */
function safeRelative(path: unknown): string | undefined {
  if (typeof path !== "string" || path === "" || path.length > 240) return undefined;
  if (path.startsWith("/") || /[\\:?#%\0]/.test(path)) return undefined;
  const parts = path.split("/");
  return parts.every((p) => p !== "" && p !== "." && p !== "..") ? path : undefined;
}

/** 渲染图优先取 SVG（矢量，放进卡片清楚），没有再取 PNG；PCB 是 PDF，卡片里放不了，不用 */
function pickImage(visual: unknown): string | undefined {
  if (!isObject(visual)) return undefined;
  return safeRelative(visual.schematicSvg) ?? safeRelative(visual.schematicPng);
}

function parsePayload(result: HostToolResult): Json | undefined {
  if (isObject(result.structuredContent)) return result.structuredContent;
  try {
    const parsed: unknown = JSON.parse(result.text);
    return isObject(parsed) ? parsed : undefined;
  } catch {
    return undefined;
  }
}

/** 一次改图的结果记成一条；不是改图成功的结果（出错、状态未知）不记 */
export function recordOf(result: HostToolResult): ApplyRecord | undefined {
  if (result.isError) return undefined;
  const payload = parsePayload(result);
  if (payload?.status !== "verified" || !isObject(payload.semanticDiff)) return undefined;
  const visuals = isObject(payload.visuals) ? payload.visuals : {};
  const relative = payload.pathsRelativeToRunDir === true;
  const runPrefix = result.resourceLinks
    ?.map((l) => /^(nexteda:\/\/run\/[^/]+\/[^/]+\/)/.exec(l.uri)?.[1])
    .find((p) => p !== undefined);
  const before = relative ? pickImage(visuals.before) : undefined;
  const after = relative ? pickImage(visuals.after) : undefined;
  return {
    diff: payload.semanticDiff,
    ...(before ? { before } : {}),
    ...(after ? { after } : {}),
    ...(runPrefix ? { runPrefix } : {}),
    ...(typeof payload.visualsWarning === "string" ? { warning: payload.visualsWarning } : {}),
  };
}

const FIELD_NAME: Record<string, string> = {
  supplier_part: "料号",
  supplier: "供应商",
  subPart: "子件",
  x: "x",
  y: "y",
  layer: "层",
  rotation: "旋转角",
  hole: "孔径",
  $value: "内容",
};

function show(value: unknown): string {
  if (value === null || value === undefined) return "无";
  if (typeof value === "string") return value === "" ? "空" : value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  return JSON.stringify(value);
}

function names(list: string[]): string {
  const shown = list.slice(0, MAX_NAMES).join("、");
  return list.length > MAX_NAMES ? `${shown} 等共 ${list.length} 个` : shown;
}

function entityLines(kind: string, added: unknown, removed: unknown, modified: unknown): string[] {
  const lines: string[] = [];
  const add = strings(added);
  const del = strings(removed);
  if (add.length > 0) lines.push(`新增${kind}：${names(add)}`);
  if (del.length > 0) lines.push(`删除${kind}：${names(del)}`);
  const mods = records(modified);
  for (const m of mods.slice(0, MAX_NAMES)) {
    const changes = records(m.changes)
      .map((c) => `${FIELD_NAME[String(c.field)] ?? show(c.field)} ${show(c.before)} → ${show(c.after)}`)
      .join("；");
    lines.push(`改了${kind} ${show(m.id)}：${changes}`);
  }
  if (mods.length > MAX_NAMES) lines.push(`另有 ${mods.length - MAX_NAMES} 个${kind}有改动，未逐个列出`);
  return lines;
}

function netLines(kind: string, added: unknown, removed: unknown, modified: unknown): string[] {
  const lines: string[] = [];
  const add = strings(added);
  const del = strings(removed);
  if (add.length > 0) lines.push(`新增${kind}：${names(add)}`);
  if (del.length > 0) lines.push(`删除${kind}：${names(del)}`);
  const mods = records(modified);
  for (const m of mods.slice(0, MAX_NAMES)) {
    const parts = [
      strings(m.addedPins).length > 0 ? `接上 ${names(strings(m.addedPins))}` : "",
      strings(m.removedPins).length > 0 ? `断开 ${names(strings(m.removedPins))}` : "",
    ].filter(Boolean);
    lines.push(`${kind} ${show(m.net)}：${parts.join("，")}`);
  }
  if (mods.length > MAX_NAMES) lines.push(`另有 ${mods.length - MAX_NAMES} 个${kind}有改动，未逐个列出`);
  return lines;
}

/** 语义 Diff 讲成普通话：器件、PCB 位置、原理图网络、PCB 网络、过孔，没变的类别不列 */
export function describeSemanticDiff(diff: Json): DiffSection[] {
  const sections: DiffSection[] = [
    { title: "器件", lines: entityLines("器件", diff.partsAdded, diff.partsRemoved, diff.partsModified) },
    {
      title: "PCB 位置",
      lines: entityLines("摆放", diff.placementsAdded, diff.placementsRemoved, diff.placementsModified),
    },
    {
      title: "原理图网络",
      lines: netLines("网络", diff.schematicNetsAdded, diff.schematicNetsRemoved, diff.schematicNetsModified),
    },
    {
      title: "PCB 网络",
      lines: netLines("网络", diff.pcbNetsAdded, diff.pcbNetsRemoved, diff.pcbNetsModified),
    },
    { title: "过孔", lines: entityLines("过孔", diff.viasAdded, diff.viasRemoved, diff.viasModified) },
  ];
  return sections.filter((s) => s.lines.length > 0);
}

/** 宿主给的 `resources/read` 内容读成一张图；格式不对或太大返回原因 */
async function loadImage(
  host: Pick<HostMcpGateway, "readResourceContents">,
  uri: string,
  relative: string,
): Promise<{ image: DiffImage } | { reason: string }> {
  if (!host.readResourceContents) return { reason: "宿主连接不支持读二进制资源" };
  const contents = await host.readResourceContents(uri);
  const svg = relative.endsWith(".svg");
  const bytes = svg ? Buffer.from(contents.text ?? "", "utf8") : Buffer.from(contents.blob ?? "", "base64");
  if (bytes.length === 0) return { reason: "文件是空的" };
  if (bytes.length > (svg ? MAX_SVG_BYTES : MAX_IMAGE_BYTES)) {
    return { reason: `文件有 ${(bytes.length / 1_000_000).toFixed(1)} MB，太大，没放进卡片` };
  }
  if (svg ? !/<svg[\s>]/.test(bytes.subarray(0, 4096).toString("utf8")) : !isPng(bytes)) {
    return { reason: "文件内容不是它声称的图片格式" };
  }
  return {
    image: { name: relative, mime: svg ? "image/svg+xml" : "image/png", data: bytes.toString("base64") },
  };
}

const isPng = (bytes: Buffer) =>
  bytes.length > 8 &&
  bytes.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));

const errorText = (err: unknown) => (err instanceof Error ? err.message : String(err));

/** 记着每个工作副本经过的改图，转正确认时拼出 Diff */
export class DiffCards {
  private host: Pick<HostMcpGateway, "readResourceContents"> | undefined;
  private readonly applies = new Map<string, ApplyRecord[]>();
  /** 正在进行的转正调用的工作副本：宿主在这些调用里发确认请求 */
  private readonly promoting = new Set<string>();

  /** 连上宿主后给出读资源的那一头 */
  attach(host: Pick<HostMcpGateway, "readResourceContents">): void {
    this.host = host;
  }

  /** 包一层：经过它的改图结果和转正调用被记下来，其余原样 */
  wrap<T extends HostMcpGateway>(host: T): T {
    return new Proxy(host, {
      get: (target, prop) => {
        const value = Reflect.get(target, prop, target) as unknown;
        if (prop === "callTool") {
          return async (name: string, args: Record<string, unknown>, options?: { signal?: AbortSignal }) => {
            const runId = name === PROMOTE_TOOL && typeof args.runId === "string" ? args.runId : undefined;
            if (runId) this.promoting.add(runId);
            try {
              const result = await target.callTool(name, args, options);
              if (EDIT_TOOLS.has(name)) this.observeApply(args, result);
              return result;
            } finally {
              if (runId) this.promoting.delete(runId);
            }
          };
        }
        return typeof value === "function" ? (value as (...a: unknown[]) => unknown).bind(target) : value;
      },
    });
  }

  private observeApply(args: Record<string, unknown>, result: HostToolResult): void {
    const runId = workcopyRunId(args.workcopyManifest);
    const record = recordOf(result);
    if (!runId || !record) return;
    const list = [...(this.applies.get(runId) ?? []), record];
    this.applies.set(runId, list.slice(-MAX_APPLIES));
  }

  /**
   * 宿主问人要不要做某件事时调用。是转正就返回要附在卡上的 Diff（没有数据也返回，写明没有）；别的确认返回 undefined。
   */
  async forConfirmation(request: { tool?: string; message: string }): Promise<DecisionDiff | undefined> {
    if (request.tool !== PROMOTE_TOOL) return undefined;
    const candidates = [...this.promoting];
    const runId =
      candidates.length === 1 ? candidates[0] : candidates.find((id) => request.message.includes(id));
    const records = runId ? (this.applies.get(runId) ?? []) : [];
    if (records.length === 0) {
      return {
        applies: 0,
        unchanged: false,
        sections: [],
        notes: [
          "这个工作副本没有经过嘉立创改图工具（jlceda_apply_changes、jlceda_apply_schematic）的记录，所以没有器件、网络的改动说明，也没有改前改后的渲染图。上面的文件清单是宿主按真实文件算出的。",
        ],
      };
    }
    return this.compose(records);
  }

  private async compose(records: ApplyRecord[]): Promise<DecisionDiff> {
    const many = records.length > 1;
    const sections = records.flatMap((r, i) =>
      describeSemanticDiff(r.diff).map((s) =>
        many ? { ...s, title: `第 ${i + 1} 次改图 · ${s.title}` } : s,
      ),
    );
    const notes: string[] = [];
    if (many)
      notes.push(
        `这个工作副本改过 ${records.length} 次图，下面按次分开写；左图是第 1 次改图前，右图是最后一次改图后。`,
      );
    for (const r of records) if (r.warning) notes.push(`渲染图：${r.warning}`);
    const first = records.find((r) => r.before && r.runPrefix);
    const last = [...records].reverse().find((r) => r.after && r.runPrefix);
    const fetched = await this.fetchImages(first, last);
    notes.push(...fetched.notes);
    return {
      applies: records.length,
      unchanged: sections.length === 0,
      sections,
      ...(fetched.before ? { before: fetched.before } : {}),
      ...(fetched.after ? { after: fetched.after } : {}),
      notes,
    };
  }

  private async fetchImages(
    first: ApplyRecord | undefined,
    last: ApplyRecord | undefined,
  ): Promise<{ before?: DiffImage; after?: DiffImage; notes: string[] }> {
    const wanted = [
      { side: "改前", rel: first?.before, prefix: first?.runPrefix },
      { side: "改后", rel: last?.after, prefix: last?.runPrefix },
    ];
    const notes: string[] = [];
    const host = this.host;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<"timeout">((resolve) => {
      timer = setTimeout(() => resolve("timeout"), IMAGE_TIMEOUT_MS);
    });
    const loaded = await Promise.all(
      wanted.map(async ({ side, rel, prefix }) => {
        if (!rel || !prefix) return { side, result: { reason: "改图时没有请求渲染图（render: true）" } };
        if (!host) return { side, result: { reason: "宿主没有连上" } };
        const read = loadImage(host, `${prefix}${rel}`, rel).catch((err: unknown) => ({
          reason: errorText(err),
        }));
        const result = await Promise.race([read, timeout]);
        return { side, result: result === "timeout" ? { reason: "宿主 4 秒内没有回应" } : result };
      }),
    );
    clearTimeout(timer);
    const out: { before?: DiffImage; after?: DiffImage } = {};
    for (const { side, result } of loaded) {
      if ("image" in result) out[side === "改前" ? "before" : "after"] = result.image;
      else notes.push(`没有${side}渲染图：${result.reason}`);
    }
    return { ...out, notes };
  }
}

/** 运行时的 `attachment` 是不透明的，这里认出自己放进去的 Diff */
export function isDecisionDiff(value: unknown): value is DecisionDiff {
  return (
    isObject(value) &&
    typeof value.applies === "number" &&
    Array.isArray(value.sections) &&
    Array.isArray(value.notes)
  );
}
