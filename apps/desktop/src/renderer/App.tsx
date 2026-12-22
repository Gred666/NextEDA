import { useCallback, useEffect, useState } from "react";
import type { SettingsView } from "../shared/settings";
import styles from "./App.module.css";
import { type HostView, hostLabel, hostView } from "./board/labels";
import { ChatPane } from "./chat/ChatPane";
import { useAgentChat } from "./chat/useAgentChat";
import { ErrorBoundary } from "./ErrorBoundary";
import { Guide } from "./guide/Guide";
import { EDA_DOWNLOAD_URL, type GuideActionId, guideSteps } from "./guide/steps";
import { settings as settingsGlyph } from "./icon/glyphs";
import { Icon } from "./icon/Icon";
import { Mark } from "./Mark";
import { ProjectDialogs, ProjectNotices } from "./project/ProjectDialogs";
import { ProjectButton, ProjectMenu } from "./project/ProjectMenu";
import { useProject } from "./project/useProject";
import { useProjectActions } from "./project/useProjectActions";
import { SettingsDialog } from "./settings/SettingsDialog";
import { TitleBar } from "./shell/TitleBar";
import { Stage } from "./stage/Stage";

export function App() {
  const chat = useAgentChat();
  const projectState = useProject();
  const actions = useProjectActions(chat.state.exportStatus);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsView, setSettingsView] = useState<SettingsView | null>(null);
  const [edaDismissed, setEdaDismissed] = useState(() => localStorage.getItem(EDA_DISMISSED_KEY) === "1");
  const loadSettings = useCallback(() => {
    window.nexteda.settings.get().then(setSettingsView, () => setSettingsView(null));
  }, []);
  useEffect(loadSettings, [loadSettings]);
  const project = projectState.project ?? { dir: null, trusted: false };

  // 宿主连接状态由 Worker 在就绪时报上来；Worker 没就绪时不知道
  const host = hostView(chat.state.worker);
  const lead = settingsView?.settings.lead;
  const keyMissing =
    settingsView !== null &&
    lead !== undefined &&
    !settingsView.keys[lead.provider] &&
    !settingsView.envKeys[lead.provider];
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
  // 有图或有检查结论才分出右边；都没有时只有居中的对话
  const hasStage = chat.state.figure !== null || (chat.state.board?.snapshot?.evidence.length ?? 0) > 0;

  return (
    <div className={styles.shell}>
      <TitleBar>
        {project.dir === null ? (
          <button
            type="button"
            className={styles.open}
            onClick={() => projectState.run(() => window.nexteda.project.open())}
          >
            打开项目文件夹
          </button>
        ) : (
          <ProjectButton dir={project.dir} trusted={project.trusted} />
        )}
        <HostStatus host={host} hasProject={project.dir !== null} />
        <button
          type="button"
          className={styles.settings}
          aria-label="模型与密钥"
          title="模型与密钥"
          onClick={() => setSettingsOpen(true)}
        >
          <Icon glyph={settingsGlyph} decorative />
        </button>
      </TitleBar>

      {project.dir !== null && (
        <ProjectMenu
          dir={project.dir}
          trusted={project.trusted}
          run={projectState.run}
          actions={actions}
          host={host}
          board={chat.state.board}
          onAuthorize={chat.authorizePlugin}
        />
      )}

      <main className={`${styles.workspace} ${hasStage ? styles.split : styles.solo}`}>
        <ChatPane
          chat={chat}
          solo={!hasStage}
          keyMissing={keyMissing}
          model={lead?.model ?? null}
          onOpenSettings={() => setSettingsOpen(true)}
          intro={<Guide steps={steps} onAction={onGuideAction} />}
          notices={<ProjectNotices error={projectState.error} actions={actions} />}
        />
        {hasStage && (
          <ErrorBoundary>
            <Stage
              figure={chat.state.figure}
              board={chat.state.board}
              hasProject={project.dir !== null}
              actions={actions}
            />
          </ErrorBoundary>
        )}
      </main>

      <ProjectDialogs project={project} run={projectState.run} actions={actions} />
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

/** 顶栏的项目连接状态。连上了、还没开项目时界面本身看得出来，只给读屏；出了事才写出来 */
function HostStatus({ host, hasProject }: { host: HostView; hasProject: boolean }) {
  const text = hostLabel(host, hasProject);
  const quiet = host.state === "connected" || !hasProject;
  const kind =
    host.state === "connected"
      ? "pass"
      : host.state === "failed"
        ? "fail"
        : host.state === "starting" && hasProject
          ? "progress"
          : "none";
  return (
    <span
      role="status"
      className={quiet ? styles.srOnly : styles.status}
      title={host.state === "failed" ? `${text}：${host.message}` : text}
    >
      <Mark kind={kind} />
      <span className={styles.statusText}>{text}</span>
    </span>
  );
}

const EDA_DISMISSED_KEY = "nexteda.guide.eda-dismissed"; // 用户说「我不用嘉立创」，不再提示这一步
