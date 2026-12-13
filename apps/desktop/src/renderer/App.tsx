import { useEffect, useState } from "react";
import type { AppInfo } from "../shared/bridge";
import styles from "./App.module.css";
import { ErrorBoundary } from "./ErrorBoundary";
import { Mark } from "./Mark";
import { TitleBar, ViewTabs } from "./shell/TitleBar";

type BoardSection = "overview" | "timeline" | "plugins";
const SECTIONS = [
  ["overview", "项目看板"],
  ["timeline", "操作时间线"],
  ["plugins", "三层插件"],
] as const;

const BOARD_CARDS = [
  {
    title: "目标、用途与硬条件",
    detail: "尚未打开项目目录。打开开放项目文件夹后，此处直接读取 project.md。",
  },
  {
    title: "待拍板决策取舍卡",
    detail: "涉及原生 EDA 写入、联网外发、删改原件或下单付款时，在此呈交清晰取舍。",
  },
  {
    title: "原生工程改动对照",
    detail: "所有原生改板先在 .nexteda/workcopy/ 隔离执行并重开回读对账。",
  },
  {
    title: "证据与实测状态",
    detail: "严格区分实测、原生工具、手册原页、用户确认、模型推断与未验证项。",
  },
] as const;

export function App() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [section, setSection] = useState<BoardSection>("overview");

  useEffect(() => {
    let alive = true;
    window.nexteda.appInfo().then(
      (res) => alive && setInfo(res),
      () => alive && setInfo({ version: "unknown", architecture: "v2", hostConnected: false }),
    );
    return () => {
      alive = false;
    };
  }, []);

  const statusText =
    info === null
      ? "正在读取应用信息…"
      : info.hostConnected
        ? `v2 宿主已连接 · ${info.version}`
        : `未连接工程宿主 · v${info.version}`;

  return (
    <div className={styles.shell}>
      <TitleBar>
        <ViewTabs views={SECTIONS} current={section} onSelect={setSection} />
        <span role="status" className={styles.status} title={statusText}>
          <Mark kind={info?.hostConnected ? "pass" : "none"} />
          <span className={styles.statusText}>{statusText}</span>
        </span>
      </TitleBar>

      <div className={styles.workspace}>
        <main className={styles.board} aria-label="项目交付与工程状态看板">
          <ErrorBoundary>
            <div className={styles.boardHeader}>
              <h1 className={styles.heading}>项目交付与工程状态看板</h1>
              <p className={styles.subtitle}>
                当前视图：{SECTIONS.find(([k]) => k === section)?.[1]} · 无全局 IR，开放项目目录即真源
              </p>
            </div>
            <div className={styles.grid}>
              {BOARD_CARDS.map((card) => (
                <article key={card.title} className={styles.card}>
                  <h2 className={styles.cardTitle}>{card.title}</h2>
                  <p className={styles.cardBody}>{card.detail}</p>
                </article>
              ))}
            </div>
          </ErrorBoundary>
        </main>

        <aside className={styles.chatPane} aria-label="主程团队对话">
          <ErrorBoundary>
            <div className={styles.chatHeader}>
              <h2 className={styles.chatTitle}>主程团队对话</h2>
              <span className={styles.chatMeta}>Supporting Pane</span>
            </div>
            <p className={styles.chatEmpty}>
              L2 Agent 运行时（packages/agent-runtime）与 Rust MCP 宿主（crates/nexteda-host）将在垂直切片 1
              接通；此处不提供虚假 mock 回复。
            </p>
          </ErrorBoundary>
        </aside>
      </div>
    </div>
  );
}
