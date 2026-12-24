import { Fragment, useEffect, useState } from "react";
import type { PartQuery } from "../../shared/agent-protocol";
import type { ChatState, Figure } from "../chat/chat-state";
import { chevronRight } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { useSheetFocus } from "../sheet/focus";
import { PartHistory } from "./PartHistory";
import { bomRows } from "./rows";
import styles from "./Stage.module.css";

/** 物料页：位号和值来自图，型号和料号来自嘉立创读原理图的结果；没有的照实说没有 */
export function Bom({
  figure,
  facts,
  experience,
  offline,
  onLookup,
  onRead,
}: {
  figure: Figure | null;
  facts: ChatState["facts"];
  experience: ChatState["experience"];
  /** 助手进程没就绪：这时查不了 */
  offline: boolean;
  onLookup: (query: PartQuery) => void;
  /** 让团队读原理图；现在不能发话时没有 */
  onRead: (() => void) | undefined;
}) {
  const parts = facts?.parts ?? {};
  // 点开看选型和经验的那一行
  const [expanded, setExpanded] = useState<string | null>(null);
  const drawn = useSheetFocus((s) => s.drawn);
  const focus = useSheetFocus((s) => s.focus);
  const show = useSheetFocus((s) => s.show);
  const rows = bomRows(drawn, parts);
  const opened = rows.find((r) => r.refs[0] === expanded);
  const lcsc = opened?.supplierPart;
  const model = opened?.model;
  const key = lcsc ?? model;
  // 点开时查一次；一轮结束后缓存清掉，还开着的这一行再查一次
  const wanted = !offline && key !== undefined && experience[key] === undefined;
  useEffect(() => {
    if (wanted) onLookup({ ...(lcsc ? { lcsc } : {}), ...(model ? { model } : {}) });
  }, [wanted, lcsc, model, onLookup]);
  if (rows.length === 0)
    return (
      <div className={styles.blank}>
        <h2>还没有物料表</h2>
        <button type="button" className={styles.ask} disabled={!onRead} onClick={onRead}>
          读一次原理图
        </button>
      </div>
    );
  const read = Object.keys(parts).length > 0;
  const notes = [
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
      {!read && (
        <button type="button" className={styles.ask} disabled={!onRead} onClick={onRead}>
          读一次原理图
        </button>
      )}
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
            {read && <th scope="col">嘉立创料号</th>}
            <th scope="col">数量</th>
            <th scope="col">
              <span className={styles.srOnly}>选型和经验</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => {
            const onSheet = row.refs.filter((r) => drawn.some((d) => d.ref === r));
            const names = row.refs.join("、");
            const main = row.value ?? row.model;
            const id = row.refs[0] as string;
            const open_ = expanded === id;
            // 经验库按料号查；没有料号按完整型号
            const key = row.supplierPart ?? row.model;
            return (
              <Fragment key={id}>
                <tr data-picked={onSheet.length > 0 && onSheet.join() === focus.join()}>
                  <th scope="row">
                    {onSheet.length > 0 ? (
                      <button type="button" title="在图上看" onClick={() => open(onSheet)}>
                        {names}
                      </button>
                    ) : (
                      names
                    )}
                    {drawn.length > 0 && onSheet.length === 0 && (
                      <span className={styles.meta}>图上没有</span>
                    )}
                  </th>
                  <td>
                    {main ?? <span className={styles.meta}>图上没写</span>}
                    {row.model && row.model !== main && <span className={styles.meta}>{row.model}</span>}
                  </td>
                  {read && (
                    <td>
                      {row.supplierPart ?? (
                        <span className={styles.meta}>
                          {row.changed ? "改过，待重读" : row.read ? "没有料号" : "没读到"}
                        </span>
                      )}
                    </td>
                  )}
                  <td>{row.refs.length}</td>
                  <td>
                    <button
                      type="button"
                      className={styles.more}
                      aria-expanded={open_}
                      aria-label={`${names} 的选型和经验`}
                      title="选型和经验"
                      onClick={() => setExpanded(open_ ? null : id)}
                    >
                      <Icon glyph={chevronRight} size={20} decorative />
                    </button>
                  </td>
                </tr>
                {open_ && (
                  <tr className={styles.detail}>
                    <td colSpan={read ? 5 : 4}>
                      <PartHistory
                        known={key !== undefined}
                        selection={row.supplierPart ? facts?.selections[row.supplierPart] : undefined}
                        experience={key ? experience[key] : undefined}
                        stale={facts?.stale === true}
                        offline={offline}
                      />
                    </td>
                  </tr>
                )}
              </Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
