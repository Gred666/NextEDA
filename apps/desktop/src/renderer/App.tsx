import { useCallback, useEffect, useRef, useState } from "react";
import { explainProblem } from "../shared/problem";
import type { ProjectView } from "../shared/project";
import type { SettingsView } from "../shared/settings";
import styles from "./App.module.css";
import { type HostView, hostLabel, hostView } from "./board/labels";
import { ChatPane } from "./chat/ChatPane";
import { shownFigure } from "./chat/chat-state";
import { useAgentChat } from "./chat/useAgentChat";
import { ErrorBoundary } from "./ErrorBoundary";
import { Guide } from "./guide/Guide";
import { type GuideActionId, guideSteps } from "./guide/steps";
import { Boards } from "./home/Boards";
import homeStyles from "./home/Home.module.css";
import { chatStatus } from "./home/recent-text";
import { useRecentProjects } from "./home/useRecentProjects";
import { folderOpen, settings as settingsGlyph } from "./icon/glyphs";
import { Icon } from "./icon/Icon";
import { Mark } from "./Mark";
import { baseName, ProjectDialogs, ProjectNotices } from "./project/ProjectDialogs";
import { ProjectButton, ProjectMenu, showPlugins } from "./project/ProjectMenu";
import { RoleProblems } from "./project/RoleProblems";
import { useProject } from "./project/useProject";
import { useProjectActions } from "./project/useProjectActions";
import { SettingsDialog } from "./settings/SettingsDialog";
import { useSheetFocus } from "./sheet/focus";
import { type Leaving, useStopGate } from "./shell/StopGate";
import { TitleBar } from "./shell/TitleBar";
import { Shop } from "./shop/Shop";
import { ShopAskDialog } from "./shop/ShopAskDialog";
import { Stage } from "./stage/Stage";

const REDO =
  "把过期的检查重做一遍：看 workspace_recheck_plan 的 steps，按顺序做；重新导出后先再列一次结论，还有效的不用再查。参数照 steps 里的写，记了新结论，旧的会自己收起来。";

const DRAW = "把现在的 PCB 导出生产文件，再画出板子给我看。";

export function App() {
  const chat = useAgentChat();
  const projectState = useProject();
  const actions = useProjectActions(chat.state.exportStatus);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [shopOpen, setShopOpen] = useState(false);
  const closeShop = useCallback(() => setShopOpen(false), []);
  /** 点「NextEDA」去了首页，对话和图还在后面 */
  const [visiting, setVisiting] = useState(false);
  const [wantedPage, setWantedPage] = useState<{ uri: string } | null>(null);
  const [settingsView, setSettingsView] = useState<SettingsView | null>(null);
  const [pluginsDismissed, setPluginsDismissed] = useState(
    () => localStorage.getItem(PLUGINS_DISMISSED_KEY) === "1",
  );
  const loadSettings = useCallback(() => {
    window.nexteda.settings.get().then(setSettingsView, () => setSettingsView(null));
  }, []);
  useEffect(loadSettings, [loadSettings]);
  const project = projectState.project ?? { dir: null, trusted: false };
  // 换了项目（包括关掉）：上一个项目的图、结论和对话清掉；没打开项目时聊的留着。第一次读到项目不算换
  const dir = projectState.project?.dir;
  const lastDir = useRef(dir);
  const { forgetProject } = chat;
  useEffect(() => {
    if (lastDir.current !== undefined && lastDir.current !== dir) {
      forgetProject(lastDir.current !== null);
      setWantedPage(null);
      setVisiting(false);
    }
    lastDir.current = dir;
  }, [dir, forgetProject]);

  // 在首页上点了位号（决定卡里的）：是要看图
  useEffect(
    () =>
      useSheetFocus.subscribe((now, before) => {
        if (now.turn !== before.turn) setVisiting(false);
      }),
    [],
  );

  // 会换掉助手进程的动作都经这里：有一轮在跑就先问
  const gate = useStopGate(chat, project);
  const change = async (leaving: Leaving, action: () => Promise<ProjectView | null>) => {
    const go = await gate.ask(leaving);
    if (go) void projectState.run(action);
    return go;
  };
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
    plugins: chat.state.board?.snapshot?.plugins ?? null,
    pluginsDismissed,
  });
  const onGuideAction = (id: GuideActionId) => {
    if (id === "open-settings") setSettingsOpen(true);
    else if (id === "open-project") void openProject();
    else if (id === "show-plugins") showPlugins();
    else {
      localStorage.setItem(PLUGINS_DISMISSED_KEY, "1");
      setPluginsDismissed(true);
    }
  };
  // 界面上的按钮能替用户发一句话：助手空着、有密钥
  const free = chat.state.worker.phase === "ready" && chat.state.activeTurnId === null && !keyMissing;
  const figure = shownFigure(chat.state);
  // 有图、有检查结论或开着插件的页面才分出右边；都没有时只有居中的对话
  const hasStage =
    figure !== null ||
    chat.state.shown.latest !== null ||
    wantedPage !== null ||
    chat.state.parts !== null ||
    chat.state.drawing !== null ||
    (chat.state.board?.snapshot?.evidence.length ?? 0) > 0 ||
    (chat.state.board?.snapshot?.logProblems.length ?? 0) > 0;

  // 还没聊过、也没有图，或者自己点过去的：首页
  const empty = chat.state.items.length === 0 && !hasStage;
  const home = empty || visiting;
  const status = chatStatus(chat.state);
  const recents = useRecentProjects(projectState.project, status, home);
  const openProject = () => change("switch", () => window.nexteda.project.open());
  const openRecent = (dir: string) =>
    change("switch", async () => {
      const opened = await window.nexteda.project.openRecent(dir);
      if (opened.ok) return opened.view;
      recents.reload();
      throw new Error(opened.reason);
    });
  const forget = async (dir: string) => {
    // 移掉打开着的那个等于关掉它
    if (dir === project.dir && !(await gate.ask("close"))) return;
    recents.forget(dir);
    // 移掉的可能就是打开着的那个
    void projectState.run(() => window.nexteda.project.get());
  };

  const asking = chat.state.shop?.asking ?? null;
  return (
    <div className={styles.shell}>
      <TitleBar
        home={home && !shopOpen}
        onHome={() => {
          setShopOpen(false);
          setVisiting(!empty);
        }}
      >
        {project.dir !== null ? (
          <ProjectButton dir={project.dir} trusted={project.trusted} />
        ) : (
          // 首页的输入框里已经有同名按钮
          !home && (
            <button type="button" className={styles.open} onClick={openProject}>
              打开项目文件夹
            </button>
          )
        )}
        <HostStatus host={host} hasProject={project.dir !== null} />
        <button
          type="button"
          className={styles.plugins}
          aria-pressed={shopOpen}
          onClick={() => setShopOpen(!shopOpen)}
        >
          插件
        </button>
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
          change={change}
          actions={actions}
          host={host}
          board={chat.state.board}
          onAuthorize={chat.authorizePlugin}
          onOpenPage={(uri) => {
            setWantedPage({ uri });
            setVisiting(false);
          }}
        />
      )}

      {shopOpen && (
        <Shop
          state={chat.state.shop}
          ready={chat.state.worker.phase === "ready" && chat.state.synced}
          act={chat.shop}
          onClose={closeShop}
        />
      )}
      {asking && (
        <ShopAskDialog
          key={asking.id}
          ask={asking}
          onAnswer={(approved) => chat.answerShop(asking.id, approved)}
        />
      )}
      {/* 插件页开着时只是藏起来：写了一半的话、图看到哪都留着 */}
      <main
        className={`${styles.workspace} ${hasStage && !home ? styles.split : styles.solo}`}
        hidden={shopOpen}
      >
        <ChatPane
          chat={chat}
          solo={!hasStage || home}
          keyMissing={keyMissing}
          model={lead?.model ?? null}
          onOpenSettings={() => setSettingsOpen(true)}
          guide={<Guide steps={steps} onAction={onGuideAction} all={home} />}
          notices={
            <>
              <ProjectNotices error={projectState.error} actions={actions} />
              <RoleProblems problems={chat.state.roleProblems} />
            </>
          }
          home={
            home
              ? {
                  title: recents.recent.length > 0 ? "接着做，还是开一块新的？" : "想做什么，直接说",
                  placeholder: homePlaceholder(project.dir, recents.recent.length > 0),
                  tools: (
                    <span className={homeStyles.tools}>
                      <button type="button" className={homeStyles.tool} onClick={openProject}>
                        <Icon glyph={folderOpen} size={16} decorative />
                        打开项目文件夹
                      </button>
                      {!empty && (
                        <button type="button" className={homeStyles.tool} onClick={() => setVisiting(false)}>
                          回到对话
                        </button>
                      )}
                    </span>
                  ),
                  below: recents.recent.length > 0 && (
                    <Boards
                      projects={recents.recent}
                      current={project.dir}
                      live={status}
                      onOpen={openRecent}
                      onBack={empty ? undefined : () => setVisiting(false)}
                      onForget={forget}
                    />
                  ),
                  onLeave: () => setVisiting(false),
                }
              : null
          }
        />
        {hasStage && (
          <div className={styles.beside} hidden={home}>
            <ErrorBoundary>
              <Stage
                figure={figure}
                board={chat.state.board}
                parts={chat.state.parts}
                drawing={chat.state.drawing}
                onRedo={free ? () => chat.send(REDO) : undefined}
                onDraw={free && project.dir !== null ? () => chat.send(DRAW) : undefined}
                offline={chat.state.worker.phase !== "ready"}
                hasProject={project.dir !== null}
                actions={actions}
                shown={chat.state.shown}
                pageLink={chat.pageLink}
                wanted={wantedPage}
                onAuthorize={chat.authorizePlugin}
              />
            </ErrorBoundary>
          </div>
        )}
      </main>

      <ProjectDialogs project={project} change={change} actions={actions} />
      {settingsOpen && (
        <SettingsDialog
          beforeSave={() => gate.ask("settings")}
          onClose={() => {
            setSettingsOpen(false);
            loadSettings();
          }}
        />
      )}
      {gate.dialog}
    </div>
  );
}

/** 话会说给谁听：开着项目就写它的名字 */
function homePlaceholder(dir: string | null, some: boolean): string {
  if (dir !== null) return `说说「${baseName(dir)}」接下来要做什么，或者点别的一块接着做`;
  return some ? "说说要做的板子，或者点下面一块接着做" : "比如：做一块 USB-C 供电的温湿度小板，尺寸越小越好";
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
      title={host.state === "failed" ? `${text}：${explainProblem(host.message).text}` : text}
    >
      <Mark kind={kind} />
      <span className={styles.statusText}>{text}</span>
    </span>
  );
}

const PLUGINS_DISMISSED_KEY = "nexteda.guide.plugins-dismissed"; // 用户说「先不管」，不再提示授权插件
