// 宿主给的英文值翻成人话（项目菜单和检查页用）。纯函数，好单测。
import type {
  BoardEvidence,
  BoardRequirement,
  BoardStatus,
  HostStatus,
  WorkerState,
} from "../../shared/agent-protocol";

/**
 * 界面看到的宿主状态。宿主状态只在助手进程就绪时报上来：进程在启动（打开、信任项目后都会重启）或已退出时，
 * 宿主的情况不知道，不能当成「没有宿主程序」，否则每次打开项目都会闪一下「没有找到…请重新安装」。
 */
export type HostView = HostStatus | { state: "starting" } | { state: "stopped" };

export const hostView = (worker: WorkerState): HostView =>
  worker.phase === "ready" ? worker.host : { state: worker.phase === "starting" ? "starting" : "stopped" };

/** 顶栏的项目状态 */
export function hostLabel(host: HostView, hasProject: boolean): string {
  if (host.state === "connected") return "项目已连接";
  if (host.state === "failed") return "项目连接失败";
  if (!hasProject) return "还没有打开项目";
  if (host.state === "starting") return "正在连接项目…";
  if (host.state === "stopped") return "助手已退出，项目没有连上";
  return "没有找到读取工程的程序";
}

export const SOURCE_LABEL: Record<string, string> = {
  measurement: "用仪器或实物量过",
  tool: "检查程序跑出来的",
  datasheet: "对照器件手册原页核的",
  user: "你确认过",
  inference: "AI 推断的，没有实际核过",
  unverified: "还没有人核过",
};

const two = (n: number) => String(n).padStart(2, "0");

/** 谁说的：工具写明哪个插件的哪个工具、哪个版本、什么时候；助手写的脚本不能看着像插件的检查 */
export function sourceLabel(e: Pick<BoardEvidence, "source" | "by">): string {
  if (!e.by) return SOURCE_LABEL[e.source] ?? e.source;
  const at = new Date(e.by.at);
  const when = `${at.getMonth() + 1}-${at.getDate()} ${two(at.getHours())}:${two(at.getMinutes())}`;
  if (e.by.script) return `助手自己写的脚本查的（${e.by.plugin} ${e.by.version} 跑的），${when}`;
  return `${e.by.plugin} ${e.by.version} 的 ${e.by.tool} 查的，${when}`;
}

export const verdictLabel = (verdict: string) =>
  ({ pass: "通过", fail: "没通过", insufficient: "资料不够，下不了结论", unverified: "还没核" })[verdict] ??
  verdict;

export function handoverLabel(status: Pick<BoardStatus, "mode" | "handoverMode">): string {
  if (status.mode === "readonly" || status.handoverMode === "readonly") return "只读，助手不写";
  if (status.handoverMode === "user_editing") return "你在手改，助手暂停写入";
  if (status.handoverMode === "host_controlled") return "助手可以动手";
  return status.handoverMode || "未知";
}

export const modeLabel = (mode: string) =>
  mode === "readonly" ? "只读" : mode === "managed" ? "受管（改动先在工作副本里做）" : mode || "未知";

type Phrase = readonly [pattern: RegExp, say: (...groups: string[]) => string];

const NOUN: Record<string, string> = { requirement: "需求", decision: "取舍" };

/** 宿主给的原因是英文一句话（`crates/host/src/evidence_deps.rs`、`workspace/judge.rs`、`chain.rs`） */
const REASONS: readonly Phrase[] = [
  [/^bound file modified: (.+)$/, (file) => `改了 ${file}`],
  [/^bound file removed: (.+)$/, (file) => `删了 ${file}`],
  [/^(requirement|decision) \[(.+?)\] changed in .+$/, (kind, n) => `${NOUN[kind ?? ""]} ${n} 改了`],
  [/^(requirement|decision) \[(.+?)\] removed from .+$/, (kind, n) => `${NOUN[kind ?? ""]} ${n} 删了`],
  [
    /^(requirement|decision) \[(.+?)\] now appears more than once in (.+)$/,
    (kind, n, file) => `${file} 里有不止一条 ${n}，分不清说的是哪条${NOUN[kind ?? ""]}`,
  ],
  [/^datasheet (\w+) is no longer in the project$/, () => "手册换过或删了"],
  [/^project fingerprints changed since recording$/, () => "工程改过，它没写明只看哪些文件"],
  [
    /^checked on work copy (\S+); the project does not hold that content$/,
    (copy) => `在工作副本 ${copy} 上查的，工程里现在不是那份内容`,
  ],
  [/^work copy (\S+) was discarded$/, (copy) => `工作副本 ${copy} 已经扔掉`],
  [/^#(\d+) took its place$/, (id) => `你定了以第 ${id} 条为准`],
  [/^#(\d+) is the same check made later$/, (id) => `第 ${id} 条是后来重做的同一项检查`],
  [/^(\S+) removed$/, (file) => `删了 ${file}`],
  [/^cannot compare (\S+?): .+$/, (key) => `读不出 ${key}，没法比`],
  [
    /^recorded on another computer, and nobody here has confirmed whose it is/,
    () => "别的电脑签的，还没确认是谁",
  ],
  [/^recorded with another key/, () => "用别的密钥记的，这台电脑核不了"],
  [/^written by a newer NextEDA/, () => "由更新的 NextEDA 写的，升级后才能用"],
  [/^not written by NextEDA, or changed since/, () => "不是 NextEDA 写的，或者写完又被改过"],
];

/** 认不出的照原样给，不能吞掉 */
export function staleReason(reason: string): string {
  for (const [pattern, say] of REASONS) {
    const found = pattern.exec(reason);
    if (found) return say(...found.slice(1));
  }
  return reason;
}

/** 证据文件里对不上的地方：`bad` 是有人动过，其余只是这台电脑核不了 */
export function logProblem(problem: string): { bad: boolean; unconfirmed: boolean; text: string } {
  const found = /^(?:lines? (.+?) )?not counted: (?:([0-9a-f, ]+?(?: and \d+ more)?): )?(.+)$/.exec(problem);
  if (found) {
    const [, lines, records, why = ""] = found;
    const all = (list: string, unit: string) => {
      const [named = "", more] = list.split(/ and (\d+) more$/);
      return `${named.replaceAll(", ", "、")}${unit}${more ? `和另外 ${more}${unit}` : ""}`;
    };
    const which = lines
      ? `旧记录第 ${all(lines, " 行")}`
      : records
        ? `记录 ${all(records, " 条")}`
        : "有的记录";
    return {
      bad: why.startsWith("not written by NextEDA"),
      unconfirmed: why.startsWith("recorded on another computer"),
      text: `${which}不算数：${staleReason(why)}`,
    };
  }
  return { bad: true, unconfirmed: false, text: `证据记录对不上：${problem}` };
}

export type EvidenceMark = "pass" | "fail" | "none";

/** 只有现在还有效、宿主核过的「通过」才画成通过；失效的、没人核过的一律画成虚线圈 */
export function evidenceMark(
  e: Pick<BoardEvidence, "verdict" | "stale" | "integrity" | "sourceUnverified">,
): EvidenceMark {
  if (e.integrity === "altered") return "fail";
  const counts = e.integrity === undefined || e.integrity === "sound" || e.integrity === "beforeMarks";
  if (e.stale || !counts) return "none";
  if (e.verdict === "fail") return "fail";
  return e.verdict === "pass" && !e.sourceUnverified ? "pass" : "none";
}

const REQUIREMENT: Record<BoardRequirement["state"], { mark: EvidenceMark; text: string }> = {
  passed: { mark: "pass", text: "满足" },
  failed: { mark: "fail", text: "不满足" },
  outdated: { mark: "none", text: "查过，但结论都过期了" },
  open: { mark: "none", text: "看过，还下不了结论" },
  unchecked: { mark: "none", text: "还没有人查过" },
  ambiguous: { mark: "none", text: "文档里这个编号不止一条，分不清" },
};
export const requirementState = (state: BoardRequirement["state"]) => REQUIREMENT[state];

/** `req:R-1` → `需求 R-1`；工具自己起的名字（`part:R5`）只留后半 */
export function objectLabel(key: string): string {
  const [kind = "", ...rest] = key.split(":");
  const name = rest.join(":");
  if (!name) return key;
  if (kind === "datasheet") return `手册 ${name.slice(0, 8)}`;
  const noun: Record<string, string> = { req: "需求 ", decision: "取舍 ", unit: "样机测点 " };
  return `${noun[kind] ?? ""}${name}`;
}

export function reviewLabel(review: NonNullable<BoardEvidence["review"]>): string {
  const outcome =
    { no_issues: "没发现问题", issues_found: "发现了问题", incomplete: "没看完" }[review.outcome] ??
    review.outcome;
  return `${review.independent ? "另一个助手独立复核" : "复核"}${review.model ? `（${review.model}）` : ""}：${outcome}`;
}

/** 清单里的签名状态：不把 `unsigned` 之类的英文原样给人看 */
export const signatureLabel = (status: string) =>
  ({ "unsigned-local": "本机自带，未签名", unsigned: "未签名", official: "官方签名" })[status] ??
  "签名状态未知";
export const kindLabel = (kind: string) =>
  kind === "process" ? "功能插件" : kind === "pack" ? "知识包" : "插件";
