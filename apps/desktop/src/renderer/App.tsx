import { useCallback, useEffect, useState } from "react";
import type { AppInfo } from "../shared/bridge";
import type { SettingsView } from "../shared/settings";
import styles from "./App.module.css";
import { Board } from "./board/Board";
import { hostLabel, hostView } from "./board/labels";
import { ChatPane } from "./chat/ChatPane";
import { useAgentChat } from "./chat/useAgentChat";
import { ErrorBoundary } from "./ErrorBoundary";
import { Guide } from "./guide/Guide";
import { EDA_DOWNLOAD_URL, type GuideActionId, guideSteps } from "./guide/steps";
import { Mark } from "./Mark";
import { ProjectBar } from "./project/ProjectBar";
import { useProject } from "./project/useProject";
import { SettingsDialog } from "./settings/SettingsDialog";
import { TitleBar } from "./shell/TitleBar";

export function App() {
  const [info, setInfo] = useState<AppInfo | null>(null);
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

  // 宿主连接状态由 Worker 在就绪时报上来；Worker 没就绪时不知道
  const worker = chat.state.worker;
  const host = hostView(worker);
  const hostText = hostLabel(host, project.dir !== null);
  const lead = settingsView?.settings.lead.provider;
  const keyMissing =
    settingsView !== null && lead !== undefined && !settingsView.keys[lead] && !settingsView.envKeys[lead];
  const steps = guideSteps({
    settings: settingsView,
    project: projectState.project,
    host,
    eda: chat.state.eda,
    edaDismissed,
  });
  const onGuideAction = (id: GuideActionId) => {
    if (id === "open-settings") setSettingsOpen(true);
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
        <span role="status" className={styles.status} title={statusTitle}>
          <Mark
            kind={
              host.state === "connected"
                ? "pass"
                : host.state === "failed"
                  ? "fail"
                  : host.state === "starting" && project.dir !== null
                    ? "progress"
                    : "none"
            }
          />
          <span className={styles.statusText}>{statusText}</span>
        </span>
      </TitleBar>

      <div className={styles.workspace}>
        <main className={styles.board} aria-label="项目交付与工程状态看板">
          <ErrorBoundary>
            <div className={styles.boardHeader}>
              <h1 className={styles.heading}>项目交付与工程状态看板</h1>
              <p className={styles.subtitle}>助手的改动先在副本里做，你同意后才写进工程。</p>
              <ProjectBar
                {...projectState}
                confirming={trustAsked}
                setConfirming={setTrustAsked}
                exportStatus={chat.state.exportStatus}
              />
            </div>
            <Guide steps={steps} onAction={onGuideAction} />
            <Board
              hasProject={project.dir !== null}
              host={host}
              board={chat.state.board}
              pendingDecisions={pendingDecisions}
              onAuthorize={chat.authorizePlugin}
            />
          </ErrorBoundary>
        </main>

        <ChatPane chat={chat} keyMissing={keyMissing} onOpenSettings={() => setSettingsOpen(true)} />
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
