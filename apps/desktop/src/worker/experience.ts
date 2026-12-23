// 物料页点开一颗料时，到宿主的经验库里查它的记录（只读工具 `experience_query`，#390）。
// 库的搜索是关键词匹配，会带出别的料：这里只留料号或完整型号对得上的。
import type { HostMcpGateway } from "@nexteda/agent-runtime";
import type { ExperienceAnswer, ExperienceRecord, PartQuery } from "../shared/agent-protocol";

export const EXPERIENCE_TOOL = "experience_query";

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const str = (v: unknown): string | undefined => (typeof v === "string" && v.trim() ? v.trim() : undefined);

/** 宿主的字段名 → 界面上的叫法（`crates/host/src/experience.rs` 的 `EVIDENCE_COLUMNS`） */
const DETAILS: [string, string][] = [
  ["symptom", "故障现象"],
  ["cause", "原因"],
  ["datasheetDocument", "手册"],
  ["datasheetPages", "页码"],
  ["boardVersion", "板子版本"],
  ["samples", "能工作的样机"],
  ["measurement", "实测记录"],
  ["voltage", "电压"],
  ["load", "负载"],
  ["temperature", "温度"],
];

function record(mpn: string, raw: Json): ExperienceRecord {
  const at = typeof raw.recordedAtMs === "number" ? raw.recordedAtMs : undefined;
  return {
    mpn,
    level: str(raw.level) ?? "",
    conditions: str(raw.conditions) ?? "",
    ...(at !== undefined ? { at } : {}),
    details: DETAILS.flatMap(([key, label]) => {
      const value = str(raw[key]);
      return value ? [{ label, value }] : [];
    }),
  };
}

export async function lookupExperience(
  host: Pick<HostMcpGateway, "callTool">,
  { lcsc, model }: PartQuery,
): Promise<ExperienceAnswer> {
  const query = lcsc ?? model;
  if (!query) return { error: "没有料号也没有型号，查不了" };
  try {
    const result = await host.callTool(EXPERIENCE_TOOL, { query, limit: 50 });
    if (result.isError) return { error: result.text.trim() || "没有说明原因" };
    const payload: unknown = result.structuredContent ?? JSON.parse(result.text);
    const parts = isObject(payload) && Array.isArray(payload.parts) ? payload.parts.filter(isObject) : null;
    if (!parts) return { error: "宿主返回的内容读不懂" };
    const wanted = model?.toLowerCase();
    return {
      records: parts
        .filter(
          (p) =>
            (lcsc !== undefined && Array.isArray(p.lcsc) && p.lcsc.includes(lcsc)) ||
            (wanted !== undefined && str(p.mpn)?.toLowerCase() === wanted),
        )
        .flatMap((p) =>
          (Array.isArray(p.records) ? p.records.filter(isObject) : []).map((r) =>
            record(str(p.mpn) ?? "", r),
          ),
        ),
    };
  } catch (err) {
    return { error: err instanceof Error ? err.message : String(err) };
  }
}
