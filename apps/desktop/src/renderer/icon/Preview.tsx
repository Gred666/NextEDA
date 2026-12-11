// 图标的开发态样张（#115）：#preview=icons 整窗显示全部图标和状态标记，在 16 / 20 / 24 三档并排，核对自绘的和
// Material Symbols 在同一网格上粗细、大小一致。由 DevRoot 在 electron-vite dev 构建里引入，生产包里没有。
import type { ReactNode } from "react";
import { Mark, type MarkKind } from "../Mark";
import { TitleBar } from "../shell/TitleBar";
import { arrowBack, block, component, net, pad, progressActivity } from "./glyphs";
import { type Glyph, Icon, type IconSize } from "./Icon";
import styles from "./Preview.module.css";

const GLYPHS: [Glyph, string][] = [
  [arrowBack, "返回（Material）"],
  [block, "关闭（Material）"],
  [progressActivity, "进行中（Material）"],
  [component, "器件（Material）"],
  [net, "网络（自绘）"],
  [pad, "焊盘（自绘）"],
];
const SIZES: IconSize[] = [16, 20, 24];
const MARKS: [MarkKind, string][] = [
  ["pass", "通过"],
  ["fail", "失败"],
  ["none", "未完成"],
  ["insufficient", "数据不足"],
  ["progress", "进行中"],
  ["full", "已覆盖"],
  ["partial", "部分覆盖"],
  ["blind", "没覆盖"],
  ["off", "已关闭"],
];

export function iconPreview(name: string): ReactNode {
  if (name !== "icons") return null;
  return (
    <div className={styles.shell}>
      <TitleBar />
      <main className={styles.sheet}>
        <h2>图标</h2>
        <table className={styles.grid}>
          <tbody>
            {GLYPHS.map(([glyph, name]) => (
              <tr key={name}>
                <th scope="row">{name}</th>
                {SIZES.map((size) => (
                  <td key={size}>
                    <Icon glyph={glyph} size={size} label={name} />
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
        <h2>状态标记</h2>
        <ul className={styles.marks}>
          {MARKS.map(([kind, text]) => (
            <li key={kind}>
              <Mark kind={kind} />
              {text}
            </li>
          ))}
        </ul>
      </main>
    </div>
  );
}
