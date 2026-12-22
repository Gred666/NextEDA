import { useCallback, useEffect, useState } from "react";
import type { AppInfo } from "../shared/bridge";
import type { SettingsView } from "../shared/settings";
import styles from "./App.module.css";
import { Board } from "./board/Board";
import { ChatPane } from "./chat/ChatPane";
import { useAgentChat } from "./chat/useAgentChat";
import { ErrorBoundary } from "./ErrorBoundary";
import { Guide } from "./guide/Guide";
import { EDA_DOWNLOAD_URL, type GuideActionId, guideSteps } from "./guide/steps";
import { Mark } from "./Mark";
import { ProjectBar } from "./project/ProjectBar";
import { useProject } from "./project/useProject";
import { SettingsDialog } from "./settings/SettingsDialog";
import { TitleBar, ViewTabs } from "./shell/TitleBar";

type BoardSection = "overview" | "timeline" | "plugins";
const SECTIONS = [
  ["overview", "项目看板"],
  ["timeline", "操作时间线"],
  ["plugins", "三层插件"],
] as const;

export function App() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [section, setSection] = useState<BoardSection>("overview");
  const chat = useAgentChat();
  const projectState = useProject();
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [trustAsked, setTrustAsked] = useState(false);
  const [settingsView, setSettingsView] = useState<SettingsView | null>(null);
  const [edaDismissed, setEdaDismissed] = useState(() => localStorage.getItem(EDA_DISMISSED_KEY) === "1");
  const loadSettings = useCallback(() => {
    window.nexteda.settings.get().then(setSettingsView, () => setSettingsView(null));
  }, []);
  useEffect(loadSettings, [loadSettings]);
  const project = projectState.project ?? { dir: null, trusted: false };
  const pendingDecisions = chat.state.items.reduce(
    (n, item) =>
      item.kind === "agent"
        ? n + item.parts.filter((p) => p.type === "decision" && p.state === "pending").length
        : n,
    0,
  );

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
  const steps = guideSteps({
    settings: settingsView,
    project: projectState.project,
    host,
    eda: chat.state.eda,
    edaDismissed,
  });
  const onGuideAction = (id: GuideActionId) => {
    if (id === "open-settings") setSettingsOpen(true);
    else if (id === "open-project") void projectState.run(() => window.nexteda.project.open());
    else if (id === "trust") setTrustAsked(true);
    else if (id === "authorize") chat.authorizePlugin("nexteda.eda-jlceda");
    else if (id === "recheck") chat.recheckEda();
    else if (id === "download") void window.nexteda.openExternal(EDA_DOWNLOAD_URL);
    else if (id === "dismiss-eda") {
      localStorage.setItem(EDA_DISMISSED_KEY, "1");
      setEdaDismissed(true);
    }
  };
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
              <ProjectBar {...projectState} confirming={trustAsked} setConfirming={setTrustAsked} />
            </div>
            <Guide steps={steps} onAction={onGuideAction} />
            <Board
              hasProject={project.dir !== null}
              host={host}
              board={chat.state.board}
              pendingDecisions={pendingDecisions}
            />
          </ErrorBoundary>
        </main>

        <ChatPane chat={chat} onOpenSettings={() => setSettingsOpen(true)} />
      </div>
      {settingsOpen && (
        <SettingsDialog
          onClose={() => {
            setSettingsOpen(false);
            loadSettings();
          }}
        />
      )}
    </div>
  );
}

const EDA_DISMISSED_KEY = "nexteda.guide.eda-dismissed"; // 用户说「我不用嘉立创」，不再提示这一步
