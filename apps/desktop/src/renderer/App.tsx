import { useEffect, useState } from "react";
import type { AppInfo } from "../shared/bridge";
import styles from "./App.module.css";
import { ChatPane } from "./chat/ChatPane";
import { useAgentChat } from "./chat/useAgentChat";
import { ErrorBoundary } from "./ErrorBoundary";
import { Mark } from "./Mark";
import { ProjectBar } from "./project/ProjectBar";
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
  const chat = useAgentChat();

  useEffect(() => {
    let alive = true;
    window.nexteda.appInfo().then(
      (res) => alive && setInfo(res),
      () => alive && setInfo({ version: "unknown", architecture: "v2" }),
    );
    return () => {
      alive = false;
    };
  }, []);

  // 宿主连接状态由 Worker 在就绪时报上来
  const worker = chat.state.worker;
  const host = worker.phase === "ready" ? worker.host : { state: "none" as const };
  const hostText =
    host.state === "connected"
      ? `工程宿主已连接 · ${host.tools} 个工具`
      : host.state === "failed"
        ? "工程宿主连接失败"
        : "未连接工程宿主";
  const statusText = info === null ? "正在读取应用信息…" : `${hostText} · v${info.version}`;
  const statusTitle = host.state === "failed" ? `${statusText}：${host.message}` : statusText;

  return (
    <div className={styles.shell}>
      <TitleBar>
        <ViewTabs views={SECTIONS} current={section} onSelect={setSection} />
        <span role="status" className={styles.status} title={statusTitle}>
          <Mark kind={host.state === "connected" ? "pass" : host.state === "failed" ? "fail" : "none"} />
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
              <ProjectBar />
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

        <ChatPane chat={chat} />
      </div>
    </div>
  );
}
