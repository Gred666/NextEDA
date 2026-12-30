// 物料页点开一颗料时，到经验库插件里查它的记录（只读工具 `nexteda_experience__experience_query`，#390 / #595）。
// 库的搜索是关键词匹配，会带出别的料：这里只留料号或完整型号对得上的。
import type { HostMcpGateway } from "@nexteda/agent-runtime";
import type { ExperienceAnswer, ExperienceRecord, PartQuery } from "../shared/agent-protocol";

export const EXPERIENCE_TOOL = "nexteda_experience__experience_query";

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const str = (v: unknown): string | undefined => (typeof v === "string" && v.trim() ? v.trim() : undefined);

/** 经验库插件的字段名 → 界面上的叫法（`plugins/experience-library/src/store.rs` 的 `EVIDENCE_COLUMNS`） */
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

/** 库里记的是真假（`pinoutChecked`、`footprintChecked`） */
const CHECKED: [string, string][] = [
  ["pinoutChecked", "引脚定义"],
  ["footprintChecked", "封装尺寸"],
];

function record(mpn: string, raw: Json): ExperienceRecord {
  const at = typeof raw.recordedAtMs === "number" ? raw.recordedAtMs : undefined;
  return {
    mpn,
    level: str(raw.level) ?? "",
    conditions: str(raw.conditions) ?? "",
    ...(at !== undefined ? { at } : {}),
    details: [
      // 「手册核对过」这一级靠这两项说清核对了什么
      ...CHECKED.flatMap(([key, label]) =>
        typeof raw[key] === "boolean" ? [{ label, value: raw[key] ? "核对过" : "没核对" }] : [],
      ),
      ...DETAILS.flatMap(([key, label]) => {
        const value = str(raw[key]);
        return value ? [{ label, value }] : [];
      }),
    ],
  };
}

export async function lookupExperience(
  host: Pick<HostMcpGateway, "callTool">,
  { lcsc, model }: PartQuery,
): Promise<ExperienceAnswer> {
  if (!lcsc && !model) return { error: "没有料号也没有型号，查不了" };
  // 先按料号查；库里那颗料可能是按型号记的、没记料号，按料号搜不到，再按型号查一次
  const queries = [lcsc, model].filter((q): q is string => q !== undefined);
  let answer: ExperienceAnswer = { records: [] };
  for (const query of queries) {
    answer = await search(host, query, { lcsc, model });
    if (answer.error !== undefined || answer.records.length > 0) return answer;
  }
  return answer;
}

/** 没授权时宿主的原话（`crates/host/src/plugin_proxy.rs`） */
const failed = (error: string): ExperienceAnswer => ({
  error,
  ...(/tools are not pinned/.test(error) ? { unauthorized: true as const } : {}),
});

async function search(
  host: Pick<HostMcpGateway, "callTool">,
  query: string,
  { lcsc, model }: PartQuery,
): Promise<ExperienceAnswer> {
  try {
    const result = await host.callTool(EXPERIENCE_TOOL, { query, limit: 50 });
    if (result.isError) return failed(result.text.trim() || "没有说明原因");
    const payload: unknown = result.structuredContent ?? JSON.parse(result.text);
    const parts = isObject(payload) && Array.isArray(payload.parts) ? payload.parts.filter(isObject) : null;
    if (!parts) return { error: "经验库返回的内容读不懂" };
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
    return failed(err instanceof Error ? err.message : String(err));
  }
}
