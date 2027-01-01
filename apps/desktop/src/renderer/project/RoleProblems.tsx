import { useState } from "react";
import type { RoleProblem } from "../../shared/agent-protocol";
import { Mark } from "../Mark";
import styles from "./Project.module.css";
import { baseName } from "./ProjectDialogs";

const SHOWN = 3;

function describe({ file, source, name, message, loaded }: RoleProblem): string {
  const whose = source === "project" ? "项目里的" : "你自己的";
  if (!/\.md$/i.test(file)) return `${whose}角色文件夹没有读：${message}`;
  return `${whose}角色「${name}」${loaded ? "能用，但有一处不起作用" : "没有用上"}（${baseName(file)}）：${message}`;
}

/** 角色文件写错了：不说的话，用户只会发现助手不派这个角色。收起后，换了问题才再出现 */
export function RoleProblems({ problems }: { problems: readonly RoleProblem[] }) {
  const [dismissed, setDismissed] = useState("");
  const all = JSON.stringify(problems);
  if (problems.length === 0 || all === dismissed) return null;
  const more = problems.length - SHOWN;
  return (
    <section className={styles.notices} aria-label="角色文件的问题">
      {problems.slice(0, SHOWN).map((p) => (
        <p key={`${p.file}\0${p.message}`} className={styles.exportLine}>
          <Mark kind={p.loaded ? "none" : "fail"} />
          <span>{describe(p)}</span>
        </p>
      ))}
      <div className={styles.exportRow}>
        <p className={styles.exportLine}>{more > 0 ? `还有 ${more} 处。` : ""}改好后重新启动应用就会生效。</p>
        <button type="button" className={styles.text} onClick={() => setDismissed(all)}>
          收起
        </button>
      </div>
    </section>
  );
}
