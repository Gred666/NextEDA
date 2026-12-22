import { marked, type Token, type Tokens } from "marked";
import { Fragment, memo, type ReactNode } from "react";
import { toggleRef, useSheetFocus } from "../sheet/focus";
import { splitRefs } from "../sheet/refs";
import styles from "./Markdown.module.css";

/**
 * 助手文字的 Markdown 渲染（选库的调研与对比见 docs/桌面端.md「Markdown」）。
 * 安全靠结构而不是过滤：`marked` 只把文字切成词法单元，这里自己把单元变成 React 元素，没有 innerHTML，
 * 也就没有「漏过滤」这回事。文字里的原始 HTML（块级和行内）一律当文字显示；链接只放 http(s)，点击交给主进程
 * 用系统浏览器打开；图片不加载（CSP 本来就只许 self 和 data:），换成一行说明。
 */
const httpOnly = (url: string) => (/^https?:\/\//i.test(url) ? url : "");

/** 图里真有的位号变成能点的链接：点了，右边的图滑到那个器件 */
export function Refs({ text }: { text: string }) {
  const known = useSheetFocus((s) => s.refs);
  const focus = useSheetFocus((s) => s.focus);
  return splitRefs(text, known).map((piece, i) =>
    typeof piece === "string" ? (
      piece
    ) : (
      <button
        // biome-ignore lint/suspicious/noArrayIndexKey: 同一段文字里的第几个
        key={i}
        type="button"
        className={styles.ref}
        aria-pressed={focus.includes(piece.ref)}
        title={`在图上看 ${piece.ref}`}
        onClick={() => toggleRef(piece.ref)}
      >
        {piece.ref}
      </button>
    ),
  );
}

/** `plain`：链接里面不再放按钮 */
function inline(tokens: readonly Token[] | undefined, key: string, plain = false): ReactNode {
  return (tokens ?? []).map((t, i) => {
    const k = `${key}.${i}`;
    switch (t.type) {
      case "strong":
        return <strong key={k}>{inline((t as Tokens.Strong).tokens, k, plain)}</strong>;
      case "em":
        return <em key={k}>{inline((t as Tokens.Em).tokens, k, plain)}</em>;
      case "del":
        return <del key={k}>{inline((t as Tokens.Del).tokens, k, plain)}</del>;
      case "codespan":
        return <code key={k}>{(t as Tokens.Codespan).text}</code>;
      case "br":
        return <br key={k} />;
      case "escape":
        return <Fragment key={k}>{(t as Tokens.Escape).text}</Fragment>;
      case "link": {
        const link = t as Tokens.Link;
        const href = httpOnly(link.href);
        return href ? (
          <a
            key={k}
            href={href}
            title={href}
            onClick={(event) => {
              event.preventDefault();
              void window.nexteda.openExternal(href);
            }}
          >
            {inline(link.tokens, k, true)}
          </a>
        ) : (
          <span key={k}>{inline(link.tokens, k, true)}</span>
        );
      }
      case "image": {
        const alt = (t as Tokens.Image).text;
        return (
          <span key={k} className={styles.image}>
            [图片{alt ? `：${alt}` : ""}]
          </span>
        );
      }
      case "text": {
        const text = t as Tokens.Text;
        if (text.tokens) return <Fragment key={k}>{inline(text.tokens, k, plain)}</Fragment>;
        return plain ? <Fragment key={k}>{text.text}</Fragment> : <Refs key={k} text={text.text} />;
      }
      // html 以及不认识的：当文字显示，绝不当标签
      default:
        return <Fragment key={k}>{(t as { raw?: string }).raw ?? ""}</Fragment>;
    }
  });
}

/** `inItem`：列表项里的文字不再包一层段落（紧凑列表的项目就是一行字） */
function blocks(tokens: readonly Token[], key: string, inItem = false): ReactNode {
  return tokens.map((t, i) => {
    const k = `${key}.${i}`;
    switch (t.type) {
      case "space":
        return null;
      case "paragraph":
        return <p key={k}>{inline((t as Tokens.Paragraph).tokens, k)}</p>;
      // 标题一律是加粗的正文：对话栏里只有 13/14/16 三档字（design/设计.md 3.4），不另起标题字号
      case "heading":
        return (
          <p key={k} className={styles.heading}>
            {inline((t as Tokens.Heading).tokens, k)}
          </p>
        );
      case "code":
        return (
          <pre key={k}>
            <code>{(t as Tokens.Code).text}</code>
          </pre>
        );
      case "blockquote":
        return <blockquote key={k}>{blocks((t as Tokens.Blockquote).tokens, k)}</blockquote>;
      case "hr":
        return <hr key={k} />;
      case "list": {
        const list = t as Tokens.List;
        const items = list.items.map((item, j) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: 列表项的位置就是身份
          <li key={`${k}.${j}`}>
            {item.task ? `${item.checked ? "☑" : "☐"} ` : null}
            {blocks(item.tokens, `${k}.${j}`, true)}
          </li>
        ));
        return list.ordered ? <ol key={k}>{items}</ol> : <ul key={k}>{items}</ul>;
      }
      case "table": {
        const table = t as Tokens.Table;
        return (
          <div key={k} className={styles.tableWrap}>
            <table>
              <thead>
                <tr>
                  {table.header.map((cell, j) => (
                    // biome-ignore lint/suspicious/noArrayIndexKey: 表格单元格的位置就是身份
                    <th key={j}>{inline(cell.tokens, `${k}h${j}`)}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {table.rows.map((row, r) => (
                  // biome-ignore lint/suspicious/noArrayIndexKey: 同上
                  <tr key={r}>
                    {row.map((cell, c) => (
                      // biome-ignore lint/suspicious/noArrayIndexKey: 同上
                      <td key={c}>{inline(cell.tokens, `${k}r${r}c${c}`)}</td>
                    ))}
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        );
      }
      case "text": {
        const text = t as Tokens.Text;
        const content = text.tokens ? inline(text.tokens, k) : <Refs text={text.text} />;
        return inItem ? <Fragment key={k}>{content}</Fragment> : <p key={k}>{content}</p>;
      }
      default:
        return <p key={k}>{(t as { raw?: string }).raw ?? ""}</p>;
    }
  });
}

/** 一个顶层块：原文没变就不重新渲染。流式时每帧只有最后一块在长，前面的块整块跳过 */
const Block = memo(
  function Block({ token, id }: { token: Token; id: string }) {
    return <>{blocks([token], id)}</>;
  },
  (a, b) => a.token.raw === b.token.raw && a.id === b.id,
);

export function Markdown({ text }: { text: string }) {
  const tokens = marked.lexer(text, { gfm: true });
  return (
    <div className={styles.md}>
      {tokens.map((token, i) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: 顶层块只追加，位置就是身份
        <Block key={i} id={String(i)} token={token} />
      ))}
    </div>
  );
}
