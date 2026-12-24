import { useCallback, useEffect, useRef, useState } from "react";
import { explainProblem } from "../shared/problem";
import type { ProviderId, SaveResult, SettingsUpdate, SettingsView } from "../shared/settings";
import styles from "./App.module.css";
import { type HostView, hostLabel, hostView } from "./board/labels";
import { ChatPane } from "./chat/ChatPane";
import { canSend } from "./chat/chat-state";
import { useAgentChat } from "./chat/useAgentChat";
import { ModelControls } from "./composer/ModelControls";
import { ErrorBoundary } from "./ErrorBoundary";
import { Guide } from "./guide/Guide";
import { EDA_DOWNLOAD_URL, edaStep, type GuideActionId, guideSteps } from "./guide/steps";
import { type Prompt, pickPrompt } from "./home/prompts";
import { Recent } from "./home/Recent";
import { chatStatus } from "./home/recent-text";
import { useRecentProjects } from "./home/useRecentProjects";
import { Mark } from "./Mark";
import { ProjectDialogs, ProjectNotices } from "./project/ProjectDialogs";
import { ProjectButton, ProjectMenu } from "./project/ProjectMenu";
import { useProject } from "./project/useProject";
import { useProjectActions } from "./project/useProjectActions";
import { SettingsPage } from "./settings/SettingsPage";
import { TitleBar } from "./shell/TitleBar";
import { worstMark } from "./stage/rows";
import { Stage } from "./stage/Stage";
import { StageTabs } from "./stage/StageTabs";
import { useStageTab } from "./stage/useStageTab";

export function App() {
  const chat = useAgentChat();
  const projectState = useProject();
  const actions = useProjectActions(chat.state.exportStatus);
  // null 是没开；开着时可以指明展开哪一家
  const [settingsOpen, setSettingsOpen] = useState<{ provider?: ProviderId | undefined } | null>(null);
  // 引用要稳：对话里每一条都拿着它，换了就全部重画
  const openSettings = useCallback((provider?: ProviderId) => setSettingsOpen({ provider }), []);
  const openModelSettings = useCallback(() => openSettings(), [openSettings]);
  const [settingsView, setSettingsView] = useState<SettingsView | null>(null);
  const [edaDismissed, setEdaDismissed] = useState(() => localStorage.getItem(EDA_DISMISSED_KEY) === "1");
  // 读过一次了（成不成都算）：首页等它
  const [settingsRead, setSettingsRead] = useState(false);
  const loadSettings = useCallback(() => {
    window.nexteda.settings
      .get()
      .then(setSettingsView, () => setSettingsView(null))
      .finally(() => setSettingsRead(true));
  }, []);
  useEffect(loadSettings, [loadSettings]);
  // 一次一个地存：小窗里连着点几下，后一次要盖在前一次上面
  const saving = useRef<Promise<unknown>>(Promise.resolve());
  const unsaved = useRef(0);
  const [saveError, setSaveError] = useState<string | null>(null);
  const saveSettings = useCallback(
    (update: SettingsUpdate): Promise<SaveResult> => {
      // 选中的样子马上换，不等写盘
      setSettingsView((view) => view && { ...view, settings: update.settings });
      setSaveError(null);
      unsaved.current++;
      const done = saving.current.then(async (): Promise<SaveResult> => {
        try {
          const result = await window.nexteda.settings.save(update);
          // 后面还排着一次时不用这次的结果盖界面，不然选好的会跳回上一个
          if (!result.ok) loadSettings();
          else if (unsaved.current === 1) setSettingsView(result.view);
          return result;
        } catch (e) {
          loadSettings();
          return { ok: false, reason: e instanceof Error ? e.message : String(e) };
        } finally {
          unsaved.current--;
        }
      });
      saving.current = done;
      return done;
    },
    [loadSettings],
  );
  const closeSettings = () => {
    setSettingsOpen(null);
    loadSettings();
  };
  const project = projectState.project ?? { dir: null, trusted: false };
  // 换了项目（包括关掉）：上一个项目的图和结论清掉。第一次读到项目不算换
  const dir = projectState.project?.dir;
  const lastDir = useRef(dir);
  const { forgetStage } = chat;
  const { forgetTalk } = chat;
  useEffect(() => {
    if (lastDir.current !== undefined && lastDir.current !== dir) {
      forgetStage();
      // 没开项目时说的话跟着人走；从一个项目换走时，它的对话在它自己的文件里
      if (lastDir.current !== null) forgetTalk();
    }
    lastDir.current = dir;
  }, [dir, forgetStage, forgetTalk]);

  // 宿主连接状态由 Worker 在就绪时报上来；Worker 没就绪时不知道
  const host = hostView(chat.state.worker);
  const lead = settingsView?.settings.lead;
  const keyMissing =
    settingsView !== null &&
    lead !== undefined &&
    !settingsView.keys[lead.provider] &&
    !settingsView.envInUse[lead.provider];
  const edaGuide = edaStep({
    settings: settingsView,
    project: projectState.project,
    host,
    eda: chat.state.eda,
    edaDismissed,
  });
  const steps = guideSteps({
    settings: settingsView,
    project: projectState.project,
    host,
    eda: chat.state.eda,
    edaDismissed,
  });
  const onGuideAction = (id: GuideActionId) => {
    if (id === "open-settings") openSettings();
    else if (id === "open-project") void openProject();
    else if (id === "authorize") chat.authorizePlugin("nexteda.eda-jlceda");
    else if (id === "recheck") chat.recheckEda();
    else if (id === "download") void window.nexteda.openExternal(EDA_DOWNLOAD_URL);
    else if (id === "dismiss-eda") {
      localStorage.setItem(EDA_DISMISSED_KEY, "1");
      setEdaDismissed(true);
    }
  };
  // 有图或有检查结论才分出右边；都没有时只有居中的对话
  const hasStage =
    chat.state.figure !== null ||
    chat.state.facts !== null ||
    (chat.state.board?.snapshot?.evidence.length ?? 0) > 0;

  // 还没聊过、也没有图就是首页；干活时点标志也能回来，对话和图都留着
  const [atHome, setAtHome] = useState(false);
  const started = chat.state.items.length > 0 || hasStage;
  const home = atHome || !started;
  const [tab, setTab] = useStageTab(chat.state.figure);
  // 同意过的原理图记下来当首页的缩略图
  const approved = chat.state.figure?.state === "approved" ? chat.state.figure.after : undefined;
  useEffect(() => {
    if (approved) void window.nexteda.project.keepDrawing({ mime: approved.mime, data: approved.data });
  }, [approved]);
  const talk = chat.state.items.find((i) => i.kind === "user");
  // 图上那几页的动作：把话放进输入框
  const [draft, setDraft] = useState<{ text: string; replace?: boolean } | null>(null);
  const recents = useRecentProjects(projectState.project, chatStatus(chat.state), home);
  // 状态没读齐前只画底色，读齐了一次画好：不然输入框先在中间、几毫秒后又挪走
  const loaded =
    settingsRead && recents.recent !== null && (projectState.project !== null || projectState.error !== null);
  // 画过一次就不回到底色：读项目失败时，下一个操作会清掉报错，整页卸掉的话打到一半的话就丢了
  const shown = useRef(false);
  shown.current ||= loaded;
  const ready = shown.current;
  useEffect(() => {
    // 画出来了才让主进程把窗口亮出来
    if (ready) window.nexteda.painted();
  }, [ready]);
  const prompt = useRef<Prompt | null>(null);
  if (ready && !prompt.current)
    prompt.current = pickPrompt({
      hasProject: project.dir !== null || (recents.recent?.length ?? 0) > 0,
      hour: new Date().getHours(),
      last: recents.recent?.[0]?.status,
    });
  // 等新项目的助手起来再把第一句话交给它
  const [first, setFirst] = useState<{ text: string; boots: number; ready: boolean } | null>(null);
  useEffect(() => {
    if (!first?.ready) return;
    if (chat.state.worker.phase === "crashed") setFirst(null);
    else if (chat.state.worker.phase === "ready" && chat.state.boots > first.boots) {
      setFirst(null);
      setDraft({ text: "", replace: true });
      setAtHome(false);
      chat.send(first.text);
    }
  }, [first, chat.state.worker.phase, chat.state.boots, chat.send]);
  const startProject = (text: string) => {
    if (chat.state.activeTurnId) {
      void projectState.run(async () => {
        throw new Error("上一个项目的团队还在干活。回到对话里停下它，或等它做完，再开新的。");
      });
      return;
    }
    const boots = chat.state.boots;
    setFirst({ text, boots, ready: false });
    void projectState.run(async () => {
      const made = await window.nexteda.project.create(text).catch((e: unknown) => {
        setFirst(null);
        throw e;
      });
      if (!made.ok) {
        setFirst(null);
        throw new Error(made.reason);
      }
      forgetTalk();
      setFirst({ text, boots, ready: true });
      return made.view;
    });
  };
  const openProject = () => {
    setAtHome(false);
    return projectState.run(() => window.nexteda.project.open());
  };
  const openRecent = (dir: string) => {
    setAtHome(false);
    return projectState.run(async () => {
      const opened = await window.nexteda.project.openRecent(dir);
      if (opened.ok) return opened.view;
      recents.reload();
      throw new Error(opened.reason);
    });
  };
  const forget = (dir: string) => {
    recents.forget(dir);
    // 移掉的可能就是打开着的那个
    void projectState.run(() => window.nexteda.project.get());
  };

  if (!ready) return <div className={styles.shell} />;

  return (
    <div className={styles.shell}>
      <TitleBar
        onHome={
          home && !settingsOpen
            ? undefined
            : () => {
                closeSettings();
                setAtHome(true);
              }
        }
        center={
          !home && hasStage ? (
            <StageTabs
              tab={tab}
              worst={worstMark(chat.state.board?.snapshot?.evidence ?? [], chat.state.facts?.checks ?? [])}
              onPick={setTab}
            />
          ) : undefined
        }
      >
        {project.dir !== null && !(home && started) ? (
          <ProjectButton dir={project.dir} trusted={project.trusted} talk={home ? undefined : talk?.text} />
        ) : (
          // 首页上「最近的项目」旁边已经有同名按钮
          !home && (
            <button type="button" className={styles.open} onClick={openProject}>
              打开项目文件夹
            </button>
          )
        )}
        <HostStatus host={host} hasProject={project.dir !== null} />
        {/* 没开项目就聊起来的：没有板子可点，单给一个回去的按钮 */}
        {home && started && project.dir === null && (
          <button type="button" className={styles.open} onClick={() => setAtHome(false)}>
            回到对话
          </button>
        )}
        {home && !settingsOpen && (
          <button type="button" className={styles.settings} onClick={() => openSettings()}>
            设置
          </button>
        )}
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

      <main
        inert={settingsOpen !== null}
        className={`${styles.workspace} ${hasStage && !home ? styles.split : styles.solo}`}
      >
        <ChatPane
          chat={chat}
          // 刚换的模型还没送到助手时，话等它送到再发
          send={(text) => {
            // 首页上直接说话就是开一块新的；刚打开、还没聊过的项目除外，话归它
            if (home && (project.dir === null || started)) {
              startProject(text);
              return false;
            }
            setAtHome(false);
            if (unsaved.current === 0) chat.send(text);
            else void saving.current.then(() => chat.send(text));
            return true;
          }}
          solo={!hasStage}
          draft={draft}
          busy={first ? "正在建项目…" : null}
          tools={
            home && (
              <button type="button" className={styles.open} onClick={openProject}>
                打开已有的工程
              </button>
            )
          }
          keyMissing={keyMissing}
          onOpenSettings={openModelSettings}
          controls={
            <ModelControls
              view={settingsView}
              usage={chat.state.usage}
              onSave={(settings) =>
                void saveSettings({ settings, keys: {} }).then((r) => r.ok || setSaveError(r.reason))
              }
              onConnect={openSettings}
              error={saveError}
            />
          }
          // 首页不列没做完的事：用到的时候在对话里说那一句
          guide={home ? null : <Guide steps={steps} onAction={onGuideAction} />}
          notices={<ProjectNotices error={projectState.error} actions={actions} />}
          home={
            home && prompt.current
              ? {
                  prompt: prompt.current,
                  below: (
                    <Recent
                      projects={recents.recent ?? []}
                      current={project.dir}
                      onResume={started ? () => setAtHome(false) : undefined}
                      onOpen={openRecent}
                      onForget={forget}
                    />
                  ),
                }
              : null
          }
        />
        {hasStage && (
          <div className={`${styles.stageSlot} ${home ? styles.offstage : ""}`}>
            <ErrorBoundary>
              <Stage
                tab={tab}
                onPick={setTab}
                onRun={(text) => void chat.send(text)}
                canRun={canSend(chat.state)}
                onAsk={(text) => setDraft({ text })}
                figure={chat.state.figure}
                board={chat.state.board}
                facts={chat.state.facts}
                experience={chat.state.experience}
                onLookup={chat.lookupPart}
                offline={chat.state.worker.phase !== "ready"}
                hasProject={project.dir !== null}
              />
            </ErrorBoundary>
          </div>
        )}
      </main>

      <ProjectDialogs project={project} run={projectState.run} actions={actions} />
      {settingsOpen && settingsView && (
        <SettingsPage
          view={settingsView}
          save={saveSettings}
          focus={settingsOpen.provider}
          eda={edaGuide}
          onEdaAction={onGuideAction}
          onClose={closeSettings}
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
          : "warn";
  return (
    <span
      role="status"
      className={quiet ? styles.srOnly : styles.status}
      title={host.state === "failed" ? `${text}：${explainProblem(host.message).text}` : text}
    >
      <Mark kind={kind} />
      <span className={styles.statusText}>{text}</span>
    </span>
  );
}

const EDA_DISMISSED_KEY = "nexteda.guide.eda-dismissed"; // 用户说「我不用嘉立创」，不再提示这一步
