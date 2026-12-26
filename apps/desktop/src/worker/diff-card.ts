// 转正决策卡上的「改了什么」（#229 PR E）。
//
// 数据来源：嘉立创改图工具（`jlceda_apply_changes`、`jlceda_apply_schematic`、`jlceda_apply_pcb`）的结果里有 `semanticDiff`，原理图还有改前、改后渲染图在运行目录里的相对路径（PCB 只能导出 PDF，卡里不放图）；
// 宿主把运行目录里的文件用 `nexteda://run/<插件>/<运行>/<路径>` 的资源读给我们（图从宿主资源读，不外连、不放宽 CSP）。
// 转正是宿主另一次工具调用（`workspace_promote_workcopy`），要等人在卡上同意；这里把这个工作副本经过的改图记下来，
// 宿主问人的时候附在卡上。没有记录、没有图、图读不到或太大，都在 `notes` 里照实说。
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import type { DecisionDiff, DiffImage, DiffSection } from "../shared/agent-protocol";

/** 官方嘉立创插件的改图工具（宿主给插件工具加的前缀是插件 id 的下划线写法）。只认它：别的插件的同名工具不能往卡上写 Diff */
export const APPLY_TOOL = "nexteda_eda_jlceda__jlceda_apply_changes";
export const DRAW_SCHEMATIC_TOOL = "nexteda_eda_jlceda__jlceda_apply_schematic";
export const APPLY_PCB_TOOL = "nexteda_eda_jlceda__jlceda_apply_pcb";
const EDIT_TOOLS: ReadonlySet<string> = new Set([APPLY_TOOL, DRAW_SCHEMATIC_TOOL, APPLY_PCB_TOOL]);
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
  /** 改的是 PCB：改了什么另有写法（走线、铺铜、板框不在语义 Diff 里） */
  pcb?: { sections: DiffSection[]; notes: string[] };
  /** 改原理图时的额外提醒（如单脚网络、悬空线、删掉重放） */
  notes?: string[];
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

/** 一次改图的结果记成一条；不是改图成功的结果（出错、状态未知、撤回了）不记。`pcbEdit` 是改 PCB 时发出去的参数 */
export function recordOf(result: HostToolResult, pcbEdit?: Json): ApplyRecord | undefined {
  if (result.isError) return undefined;
  const payload = parsePayload(result);
  if (payload?.status !== "verified" || !isObject(payload.semanticDiff)) return undefined;
  // 插件回读核对过（status verified）才走到这里，所以发出去的参数就是改成的样子
  if (pcbEdit) return { diff: payload.semanticDiff, pcb: describePcbEdit(pcbEdit, payload) };
  const visuals = isObject(payload.visuals) ? payload.visuals : {};
  const relative = payload.pathsRelativeToRunDir === true;
  const runPrefix = result.resourceLinks
    ?.map((l) => /^(nexteda:\/\/run\/[^/]+\/[^/]+\/)/.exec(l.uri)?.[1])
    .find((p) => p !== undefined);
  const before = relative ? pickImage(visuals.before) : undefined;
  const after = relative ? pickImage(visuals.after) : undefined;
  const notes = describeSchematicNotes(payload);
  return {
    diff: payload.semanticDiff,
    ...(notes.length > 0 ? { notes } : {}),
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

const LAYER: Record<string, string> = { TOP: "顶层", BOTTOM: "底层", MULTI: "所有铜层" };
const layerName = (layer: unknown) => {
  const name = String(layer);
  const inner = /^IN(\d+)$/.exec(name);
  return inner ? `内层 ${inner[1]}` : (LAYER[name] ?? name);
};
const mm = (mil: number) => Number((mil * 0.0254).toFixed(1));
const unique = (list: string[]) => [...new Set(list)];
const COUNTED: [string, string, string][] = [
  ["layers", "铜层", "层"],
  ["tracks", "走线", "段"],
  ["vias", "过孔", "个"],
  ["pours", "铺铜", "块"],
  ["keepouts", "禁布区", "个"],
];

/** 改 PCB 的那一次讲成普通话：摆放来自语义 Diff，走线、铺铜、板框这些来自发出去的参数，数量和检查结果来自回读 */
export function describePcbEdit(edit: Json, payload: Json): { sections: DiffSection[]; notes: string[] } {
  const diff = isObject(payload.semanticDiff) ? payload.semanticDiff : {};
  const lines: string[] = [];
  if (edit.updateFromSchematic === true) lines.push("把原理图里的新器件和网络更新到 PCB");
  if (typeof edit.layerCount === "number") lines.push(`铜层改为 ${edit.layerCount} 层`);
  if (isObject(edit.outline)) {
    const rect = Array.isArray(edit.outline.rect) ? edit.outline.rect : [];
    const [, , w, h] = rect;
    lines.push(
      typeof w === "number" && typeof h === "number" ? `板框改为 ${mm(w)} × ${mm(h)} mm` : "换了板框形状",
    );
  }
  const added = strings(diff.placementsAdded);
  const removed = strings(diff.placementsRemoved);
  const moved = records(diff.placementsModified).map((m) => String(m.id));
  if (added.length > 0) lines.push(`器件放上板：${names(added)}`);
  if (removed.length > 0) lines.push(`器件从板上拿掉：${names(removed)}`);
  if (moved.length > 0) lines.push(`移动了器件：${names(moved)}`);
  if (isObject(edit.remove)) {
    const nets = strings(edit.remove.nets);
    const ids = strings(edit.remove.ids);
    if (nets.length > 0) lines.push(`删掉这些网络的走线和过孔：${names(nets)}`);
    if (ids.length > 0) lines.push(`删掉 ${ids.length} 处走线、过孔、铺铜或禁布区`);
  }
  const classes = records(edit.netClasses);
  for (const rule of classes.slice(0, MAX_NAMES)) {
    const set = [
      typeof rule.trackWidth === "number" ? `线宽 ${rule.trackWidth} mil` : "",
      typeof rule.minTrackWidth === "number" ? `最细 ${rule.minTrackWidth} mil` : "",
      typeof rule.clearance === "number" ? `间距 ${rule.clearance} mil` : "",
    ].filter(Boolean);
    lines.push(`网络 ${names(strings(rule.nets))} 的规则：${set.join("，") || "归为一类"}`);
  }
  // 这是确认卡：没逐条写出的规则也要说有，不能悄悄少掉
  const unlisted = classes.slice(MAX_NAMES);
  if (unlisted.length > 0) {
    lines.push(`另外还设了 ${unlisted.length} 类网络规则：${names(unlisted.map((r) => String(r.name)))}`);
  }
  const tracks = records(edit.tracks);
  if (tracks.length > 0) {
    lines.push(`画了 ${tracks.length} 条走线：${names(unique(tracks.map((t) => String(t.net))))}`);
  }
  const vias = records(edit.vias);
  if (vias.length > 0) {
    lines.push(`打了 ${vias.length} 个过孔：${names(unique(vias.map((v) => String(v.net))))}`);
  }
  const pours = records(edit.pours);
  if (pours.length > 0) {
    lines.push(`铺铜：${names(pours.map((p) => `${String(p.net)}（${layerName(p.layer)}）`))}`);
  }
  const keepouts = records(edit.keepouts);
  if (keepouts.length > 0) lines.push(`加了 ${keepouts.length} 个禁布区`);

  const sections: DiffSection[] = [
    { title: "PCB", lines, lumped: true },
    {
      title: "PCB 网络",
      lines: netLines("网络", diff.pcbNetsAdded, diff.pcbNetsRemoved, diff.pcbNetsModified),
    },
  ];

  const notes: string[] = [];
  const counts = isObject(payload.counts) ? payload.counts : {};
  const before = isObject(counts.before) ? counts.before : {};
  const after = isObject(counts.after) ? counts.after : {};
  const changed = COUNTED.flatMap(([key, name, unit]) =>
    typeof before[key] === "number" && typeof after[key] === "number" && before[key] !== after[key]
      ? [`${name} ${before[key]} → ${after[key]} ${unit}`]
      : [],
  );
  if (changed.length > 0) notes.push(`改完读回：${changed.join("，")}。`);
  const drc = isObject(payload.drcViolations) ? payload.drcViolations : {};
  const unrouted = isObject(payload.unrouted) ? payload.unrouted.connections : undefined;
  const checks = [
    typeof drc.before === "number" && typeof drc.after === "number"
      ? `规则检查的问题 ${drc.before} → ${drc.after} 处`
      : "",
    records(payload.newViolations).length > 0
      ? `其中 ${records(payload.newViolations).length} 处是这次新出现的`
      : "",
    typeof unrouted === "number" ? (unrouted > 0 ? `还有 ${unrouted} 处连线没接上` : "连线都接上了") : "",
  ].filter(Boolean);
  if (checks.length > 0) notes.push(`${checks.join("，")}。`);
  for (const warning of strings(payload.warnings)) {
    const empty = /^the (.+) pour on (\S+) has no copper$/.exec(warning);
    notes.push(empty ? `注意：${layerName(empty[2])}的 ${empty[1]} 铺铜是空的。` : `注意：${warning}`);
  }
  return { sections: sections.filter((s) => s.lines.length > 0), notes };
}

/** 改后开口是那一次改完时的状态，后面又改过就不作数了 */
const READ_BACK = "改完读回：";

/** 原理图改图时的提醒与改后开口（单脚网络、悬空线、未接引脚）讲成普通话 */
export function describeSchematicNotes(payload: Json): string[] {
  const notes: string[] = [];
  const warnedSingleNets = new Set<string>();
  const warnedUnconnected = new Set<string>();
  for (const warning of strings(payload.warnings)) {
    const alone = /^(.+) is left alone on net (.+)$/.exec(warning);
    if (alone?.[1] && alone[2]) {
      warnedSingleNets.add(alone[2]);
      notes.push(`注意：网络 ${alone[2]} 只剩 ${alone[1]} 一个引脚。`);
      continue;
    }
    const openPin = /^(.+) is left unconnected$/.exec(warning);
    if (openPin?.[1]) {
      warnedUnconnected.add(openPin[1]);
      notes.push(`注意：${openPin[1]} 断开后没有接到任何网络。`);
      continue;
    }
    const replaced = /^(.+) is removed and placed anew: the PCB sees a different part$/.exec(warning);
    if (replaced?.[1]) {
      notes.push(`注意：${replaced[1]} 是删掉重放的，更新到 PCB 时会被当成新器件。`);
      continue;
    }
    const dangling = /^dangling wire left at (.+)$/.exec(warning);
    if (dangling?.[1]) {
      notes.push(`注意：在 ${dangling[1]} 处留下悬空线。`);
      continue;
    }
    const covered = /^the symbol at (.+) covers (.+)$/.exec(warning);
    if (covered?.[1] && covered[2]) {
      notes.push(`注意：${covered[1]} 的符号压住了 ${covered[2]}。`);
      continue;
    }
    const outside = /^(.+) is outside the page frame /.exec(warning);
    if (outside?.[1]) {
      notes.push(`注意：${outside[1]} 超出了图框范围。`);
      continue;
    }
    notes.push(`注意：${warning}`);
  }
  const openEnds = isObject(payload.openEnds) ? payload.openEnds : undefined;
  if (openEnds) {
    if (typeof openEnds.error === "string") {
      notes.push(`未能统计未接引脚与悬空线：${openEnds.error}。`);
    } else {
      const parts: string[] = [];
      if (isObject(openEnds.singlePinNets)) {
        const extra = Object.entries(openEnds.singlePinNets)
          .filter(([net]) => !warnedSingleNets.has(net))
          .map(([net, pins]) => `${net}（${names(strings(pins))}）`);
        if (extra.length > 0) parts.push(`单脚网络 ${names(extra)}`);
      }
      const danglingWires = strings(openEnds.danglingWires);
      if (danglingWires.length > 0) {
        parts.push(`悬空线 ${danglingWires.length} 根（${names(danglingWires)}）`);
      }
      const unconnected = strings(openEnds.unconnectedPins).filter(
        (entry) => !warnedUnconnected.has(entry.split(" ")[0] ?? entry),
      );
      if (unconnected.length > 0) {
        parts.push(`未接引脚 ${names(unconnected)}`);
      }
      if (parts.length > 0) notes.push(`${READ_BACK}${parts.join("，")}。`);
    }
  }
  return notes;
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
              if (EDIT_TOOLS.has(name)) this.observeApply(args, result, name === APPLY_PCB_TOOL);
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

  private observeApply(args: Record<string, unknown>, result: HostToolResult, pcb: boolean): void {
    const runId = workcopyRunId(args.workcopyManifest);
    const record = recordOf(result, pcb ? args : undefined);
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
          "这次改动没有经过嘉立创改图工具，所以没有器件、网络的改动说明，也没有改前改后的图。要写进工程的文件清单在技术细节里，是宿主按真实文件算出的。",
        ],
      };
    }
    return this.compose(records);
  }

  private async compose(records: ApplyRecord[]): Promise<DecisionDiff> {
    const many = records.length > 1;
    const sections = records.flatMap((r, i) =>
      (r.pcb?.sections ?? describeSemanticDiff(r.diff)).map((s) =>
        many ? { ...s, title: `第 ${i + 1} 次改图 · ${s.title}` } : s,
      ),
    );
    const notes: string[] = [];
    if (many)
      notes.push(
        `这个工作副本改过 ${records.length} 次图，下面按次分开写${records.some((r) => !r.pcb) ? "；改前图是原理图第一次改之前，改后图是最后一次改之后" : ""}。`,
      );
    const drawn = records.filter((r) => !r.pcb);
    const latest = drawn.at(-1);
    for (const [i, r] of records.entries()) {
      for (const note of r.pcb?.notes ?? r.notes ?? []) {
        if (!r.pcb && r !== latest && note.startsWith(READ_BACK)) continue;
        notes.push(many ? `第 ${i + 1} 次：${note}` : note);
      }
    }
    if (drawn.length < records.length) notes.push("PCB 的改动没有能在这里看的图（嘉立创只能导出 PDF）。");
    for (const r of drawn) if (r.warning) notes.push(`渲染图：${r.warning}`);
    const first = drawn.find((r) => r.before && r.runPrefix);
    const last = [...drawn].reverse().find((r) => r.after && r.runPrefix);
    const fetched: { before?: DiffImage; after?: DiffImage; notes: string[] } =
      drawn.length > 0 ? await this.fetchImages(first, last) : { notes: [] };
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
