import {
  EXPERIENCE_PLUGIN_ID,
  type ExperienceAnswer,
  type ExperienceRecord,
  type SelectionFact,
  type SelectionStatus,
} from "../../shared/agent-protocol";
import { Mark, type MarkKind } from "../Mark";
import { Explained } from "../Technical";
import styles from "./Stage.module.css";

/** 选型检查的五关和「和别的料比过」（`docs/器件选型.md`） */
const GATES: Record<string, string> = {
  identity: "料号是真的",
  parameters: "参数来自这一家的手册",
  worstCase: "最坏情况够用",
  fit: "装得上",
  supply: "买得到",
  comparison: "和别的料比过",
};

const STATUS: Record<SelectionStatus, { mark: MarkKind; text: string }> = {
  pass: { mark: "pass", text: "过" },
  unverified: { mark: "none", text: "未验证" },
  fail: { mark: "fail", text: "不过" },
};

/** 经验库的等级（`plugins/experience-library/src/store/entry.rs` 的 `level_label`） */
const LEVELS: Record<string, { mark: MarkKind; text: string }> = {
  datasheet_checked: { mark: "partial", text: "手册核对过" },
  board_built: { mark: "pass", text: "上过板" },
  measured_ok: { mark: "pass", text: "实测合格" },
  problem: { mark: "fail", text: "有问题" },
};

const day = (at: number) => new Date(at).toLocaleDateString("zh-CN");

function Record({ record }: { record: ExperienceRecord }) {
  const level = LEVELS[record.level] ?? { mark: "none" as const, text: record.level };
  return (
    <li>
      <Mark kind={level.mark} />
      <span>
        <span className={styles.subject}>
          {level.text}
          {record.at !== undefined && <span className={styles.date}>{day(record.at)}</span>}
        </span>
        <span className={styles.meta}>适用条件：{record.conditions}</span>
        {record.details.map((d) => (
          <span key={d.label} className={styles.meta}>
            {d.label}：{d.value}
          </span>
        ))}
      </span>
    </li>
  );
}

/** 物料页里一颗料点开后的两段：这次跑过的选型检查，和经验库里的记录。没有的照实说没有 */
export function PartHistory({
  known,
  selection,
  experience,
  stale,
  offline,
  onAuthorize,
}: {
  /** 助手进程没就绪 */
  offline: boolean;
  /** 有料号或型号可查 */
  known: boolean;
  selection: SelectionFact | undefined;
  /** 还没回来是 undefined */
  experience: ExperienceAnswer | undefined;
  stale: boolean;
  onAuthorize: (pluginId: string) => void;
}) {
  if (!known) return <p className={styles.meta}>料号和型号都还没读到，查不了。让助手读一次原理图。</p>;
  return (
    <div className={styles.history}>
      <section aria-label="选型检查">
        <h3>选型检查</h3>
        {selection ? (
          <>
            <p className={styles.meta}>
              {selection.role}
              {stale && "（助手退出前跑的）"}
            </p>
            <ul>
              {selection.gates.map((g) => (
                <li key={g.gate}>
                  <Mark kind={STATUS[g.status].mark} />
                  <span>
                    <span className={styles.subject}>
                      {GATES[g.gate] ?? g.gate}：{STATUS[g.status].text}
                    </span>
                    {g.reasons.map((reason) => (
                      <span key={reason} className={styles.meta}>
                        {reason}
                      </span>
                    ))}
                  </span>
                </li>
              ))}
            </ul>
          </>
        ) : (
          <p className={styles.meta}>这次打开项目后没跑过这颗料的选型检查。</p>
        )}
      </section>
      <section aria-label="经验库" aria-busy={experience === undefined && !offline}>
        <h3>经验库</h3>
        {experience === undefined ? (
          <p className={styles.meta}>{offline ? "助手没在运行，现在查不了。" : "正在查…"}</p>
        ) : experience.unauthorized ? (
          <div className={styles.meta}>
            <p>经验库是一个插件，在这个项目里要先授权才能查。授权前会给你看它的工具说明。</p>
            <button type="button" className={styles.quiet} onClick={() => onAuthorize(EXPERIENCE_PLUGIN_ID)}>
              授权经验库
            </button>
          </div>
        ) : experience.error !== undefined ? (
          <div className={styles.meta}>
            <Explained what="经验库没查成：" raw={experience.error} />
          </div>
        ) : experience.records?.length ? (
          <ul>
            {experience.records.map((record, n) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: 一次查询的结果，顺序不变
              <Record key={n} record={record} />
            ))}
          </ul>
        ) : (
          <p className={styles.meta}>经验库里没有这颗料的记录。</p>
        )}
      </section>
    </div>
  );
}
