import type { BoardEvidence } from "../../shared/agent-protocol";
import { evidenceMark } from "../board/labels";
import { Mark } from "../Mark";
import { splitRefs } from "./refs";
import styles from "./Sheet.module.css";

/** 图上选中了一个器件：它是什么、查过它的结论 */
export function PartCard({
  name,
  value,
  pins,
  evidence,
}: {
  name: string;
  value?: string | undefined;
  /** 图上数得出引脚时才有 */
  pins?: number;
  evidence: readonly BoardEvidence[];
}) {
  const about = evidence.filter((e) =>
    splitRefs(e.subject, new Set([name])).some((p) => typeof p !== "string"),
  );
  return (
    <aside className={styles.part} aria-label={`器件 ${name}`}>
      <h3>
        {name}
        {value && <span>{value}</span>}
      </h3>
      {pins !== undefined && <p>{pins} 个引脚</p>}
      {about.map((e) => (
        <p key={e.id} className={styles.about}>
          <Mark kind={evidenceMark(e)} />
          {e.subject}
        </p>
      ))}
    </aside>
  );
}
