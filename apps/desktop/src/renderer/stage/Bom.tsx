import { Fragment, useState } from "react";
import type { BoardEvidence } from "../../shared/agent-protocol";
import type { ChatState, Figure } from "../chat/chat-state";
import { chevronRight } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { useSheetFocus } from "../sheet/focus";
import { Findings } from "./Checks";
import { about, bomRows } from "./rows";
import styles from "./Stage.module.css";

/** 物料页：位号和值来自图，型号和料号来自助手最近一次读到的器件表；没有的照实说没有 */
export function Bom({
  figure,
  parts,
  evidence,
}: {
  figure: Figure | null;
  parts: ChatState["parts"];
  evidence: readonly BoardEvidence[];
}) {
  // 点开看结论的那一行
  const [expanded, setExpanded] = useState<string | null>(null);
  const drawn = useSheetFocus((s) => s.drawn);
  const focus = useSheetFocus((s) => s.focus);
  const show = useSheetFocus((s) => s.show);
  const rows = bomRows(drawn, parts?.list ?? {});
  if (rows.length === 0)
    return (
      <div className={styles.blank}>
        <h2>还没有物料表</h2>
        <p>让助手读一次原理图，这里列出位号、型号和料号。</p>
      </div>
    );
  const read = parts !== null;
  const notes = [
    !read && "料号还没读到：让助手读一次原理图就有了。",
    parts?.edited && "读过之后工程又改过，型号和料号可能旧了：让助手照现在的工程重新读一次原理图。",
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
            <th scope="col">料号</th>
            <th scope="col">数量</th>
            <th scope="col">
              <span className={styles.srOnly}>查过的结论</span>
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
            const found = open_ ? about(evidence, row.refs) : [];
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
                  <td>
                    {row.supplierPart ?? (
                      <span className={styles.meta}>
                        {row.read ? "没有料号" : read ? "没读到" : "还没读到"}
                      </span>
                    )}
                  </td>
                  <td>{row.refs.length}</td>
                  <td>
                    <button
                      type="button"
                      className={styles.more}
                      aria-expanded={open_}
                      aria-label={`${names} 查过的结论`}
                      title="查过的结论"
                      onClick={() => setExpanded(open_ ? null : id)}
                    >
                      <Icon glyph={chevronRight} size={20} decorative />
                    </button>
                  </td>
                </tr>
                {open_ && (
                  <tr className={styles.detail}>
                    <td colSpan={5}>
                      {found.length > 0 ? (
                        <Findings evidence={found} />
                      ) : (
                        <p className={styles.meta}>还没有哪条结论写明和它有关。</p>
                      )}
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
