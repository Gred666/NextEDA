import type { PartFact } from "../../shared/agent-protocol";
import type { Figure } from "../chat/chat-state";
import { useSheetFocus } from "../sheet/focus";
import { bomRows } from "./rows";
import styles from "./Stage.module.css";

/** 物料页：位号和值来自图，型号和料号来自嘉立创读原理图的结果；没有的照实说没有 */
export function Bom({ figure, parts }: { figure: Figure | null; parts: Record<string, PartFact> }) {
  const drawn = useSheetFocus((s) => s.drawn);
  const focus = useSheetFocus((s) => s.focus);
  const show = useSheetFocus((s) => s.show);
  const rows = bomRows(drawn, parts);
  if (rows.length === 0)
    return (
      <div className={styles.blank}>
        <h2>还没有物料表</h2>
        <p>让助手读一次原理图，这里列出位号、型号和嘉立创料号。</p>
      </div>
    );
  const read = Object.keys(parts).length > 0;
  const notes = [
    !read && "料号还没读到：让助手读一次原理图就有了。",
    rows.some((r) => r.changed) && "读过料号之后改过的器件，要让助手重新读一次原理图。",
    figure?.state === "pending" && "按还没写进工程的那张图列出。",
    drawn.length === 0 && "现在没有图可对照，下面是上次读原理图时的器件。",
  ].filter((n): n is string => Boolean(n));
  const count = rows.reduce((n, r) => n + r.refs.length, 0);
  // 翻到原理图页后这一行就不在了：焦点交给原理图页签，键盘不掉到页面开头
  const open = (refs: string[]) => {
    show(refs);
    document.getElementById("stage-tab-sch")?.focus();
  };
  return (
    <div className={styles.bom}>
      {notes.map((n) => (
        <p key={n} className={styles.note}>
          {n}
        </p>
      ))}
      <table>
        <caption>
          {count} 个器件，{rows.length} 行
        </caption>
        <thead>
          <tr>
            <th scope="col">位号</th>
            <th scope="col">器件</th>
            <th scope="col">嘉立创料号</th>
            <th scope="col">数量</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => {
            const onSheet = row.refs.filter((r) => drawn.some((d) => d.ref === r));
            const names = row.refs.join("、");
            const main = row.value ?? row.model;
            return (
              <tr key={row.refs[0]} data-picked={onSheet.length > 0 && onSheet.join() === focus.join()}>
                <th scope="row">
                  {onSheet.length > 0 ? (
                    <button type="button" title="在图上看" onClick={() => open(onSheet)}>
                      {names}
                    </button>
                  ) : (
                    names
                  )}
                  {drawn.length > 0 && onSheet.length === 0 && <span className={styles.meta}>图上没有</span>}
                </th>
                <td>
                  {main ?? <span className={styles.meta}>图上没写</span>}
                  {row.model && row.model !== main && <span className={styles.meta}>{row.model}</span>}
                </td>
                <td>
                  {row.supplierPart ?? (
                    <span className={styles.meta}>
                      {row.changed ? "改过，待重读" : row.read ? "没有料号" : read ? "没读到" : "还没读到"}
                    </span>
                  )}
                </td>
                <td>{row.refs.length}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
