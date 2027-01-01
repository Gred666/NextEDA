import { type ReactNode, useEffect, useRef, useState } from "react";
import type { ModelsReport } from "../../shared/agent-protocol";
import {
  isOver,
  type WorkflowAction,
  type WorkflowListed,
  type WorkflowRunNow,
  type WorkflowsState,
} from "../../shared/workflows";
import { whenText } from "../home/recent-text";
import { arrowBack } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { Mark } from "../Mark";
import { firstClickOnly } from "../once";
import { Technical } from "../Technical";
import styles from "./Flow.module.css";
import { FlowRun } from "./FlowRun";
import { FlowSetup } from "./FlowSetup";
import { useFlowFocus } from "./focus";
import { StopAsk } from "./StopAsk";
import { listedSaid, problemWords, runSaid } from "./words";

/** 这场对话里跑过的一次；`cut`：助手进程没了，停在那里 */
export interface ShownRun {
  run: WorkflowRunNow;
  cut?: true;
}

/** 流程页：列表、看一个没跑的、看跑着的（样稿 design/mockups/546-workflows.html） */
export function Flows({
  state,
  runs,
  models,
  offline,
  act,
}: {
  state: WorkflowsState | null;
  runs: ReadonlyMap<string, ShownRun>;
  models: ModelsReport | null;
  /** 助手进程没在运行 */
  offline: boolean;
  act: (action: WorkflowAction) => void;
}) {
  const { view, go } = useFlowFocus();
  // 开始了一次，或打开了上次没跑完的：翻到它那里
  const runId = state?.run?.runId;
  const last = useRef(runId);
  useEffect(() => {
    if (runId && runId !== last.current) go({ at: "run", runId });
    last.current = runId;
  }, [runId, go]);

  // 按钮按完就没了（同意、回到列表、再试一次）：焦点放到这一页的标题上，不掉到窗口开头
  const page = useRef<HTMLDivElement>(null);
  const focused = useRef<Element>(null);
  useEffect(() => {
    const el = page.current;
    if (!el) return;
    const changed = new MutationObserver(() => {
      if (!focused.current || focused.current.isConnected) return;
      focused.current = null;
      const title = el.querySelector("h2");
      if (!title || document.activeElement !== document.body) return;
      title.tabIndex = -1;
      title.focus({ preventScroll: true });
    });
    changed.observe(el, { childList: true, subtree: true });
    return () => changed.disconnect();
  }, []);
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: 只看里面的焦点、挡连点的第二下
    <div
      ref={page}
      className={styles.flows}
      onFocus={(e) => {
        focused.current = e.target;
      }}
      onClickCapture={firstClickOnly}
    >
      {content()}
    </div>
  );

  function content() {
    if (!state)
      return <p className={styles.empty}>{offline ? "助手没在运行，流程现在看不了。" : "正在读流程…"}</p>;
    const listed = view.at === "flow" && state.listed.find(({ id }) => id === view.id);
    if (listed) return <FlowSetup key={listed.id} flow={listed} state={state} models={models} act={act} />;
    const shown = view.at === "run" && runs.get(view.runId);
    if (shown)
      return (
        <FlowRun
          key={shown.run.runId}
          {...shown}
          state={state}
          act={act}
          onReopen={() => reopen(shown.run.runId)}
        />
      );
    if (view.at === "resume")
      return <Reopening runId={view.runId} state={state} act={act} onAgain={() => reopen(view.runId)} />;
    return <List state={state} act={act} onReopen={reopen} />;
  }

  function reopen(wanted: string) {
    go({ at: "resume", runId: wanted });
    act({ do: "resume", runId: wanted });
  }
}

/** 顶上那一条：回到列表、名字、现在怎样，右边是能做的事 */
export function FlowBar({ name, said, children }: { name: string; said: ReactNode; children?: ReactNode }) {
  const go = useFlowFocus((s) => s.go);
  return (
    <div className={styles.bar}>
      <button
        type="button"
        className={styles.iconButton}
        aria-label="回到流程列表"
        title="回到流程列表"
        onClick={() => go({ at: "list" })}
      >
        <Icon glyph={arrowBack} decorative />
      </button>
      <h2>{name}</h2>
      <span className={styles.barSaid}>{said}</span>
      <div className={styles.barDo}>{children}</div>
    </div>
  );
}

/** 上一个动作没做成 */
export function Failed({ state }: { state: WorkflowsState }) {
  const { failed } = state;
  return (
    failed && (
      <div role="alert" className={styles.failed}>
        <Mark kind="fail" />
        <div>
          {failed.text}
          <Technical detail={failed.detail} />
        </div>
      </div>
    )
  );
}

function List({
  state,
  act,
  onReopen,
}: {
  state: WorkflowsState;
  act: (action: WorkflowAction) => void;
  onReopen: (runId: string) => void;
}) {
  const go = useFlowFocus((s) => s.go);
  const [dropping, setDropping] = useState<string | null>(null);
  const { listed, skipped, run, unfinished, projectOff } = state;
  const current = run && !isOver(run) ? run : undefined;
  const others = unfinished.filter(({ runId }) => runId !== run?.runId);
  const nameOf = (id: string) => listed.find((flow) => flow.id === id)?.name ?? id;
  const said = current && runSaid(current);
  return (
    <div className={styles.list}>
      <Failed state={state} />
      {current && said && (
        <div className={styles.current}>
          <Mark kind={said.mark} />
          <div>
            <h3>{current.name}</h3>
            <p>{said.text}</p>
          </div>
          <button
            type="button"
            className={styles.solid}
            onClick={() => go({ at: "run", runId: current.runId })}
          >
            去看看
          </button>
        </div>
      )}
      {others.length > 0 && (
        <section>
          <h2>没跑完的</h2>
          <ul>
            {others.map(({ runId, id, startedAt }) => (
              <li key={runId}>
                <div>
                  <h3>{nameOf(id)}</h3>
                  <p>{whenText(Date.parse(startedAt), Date.now())}开始的</p>
                </div>
                <button type="button" className={styles.quiet} onClick={() => setDropping(runId)}>
                  不要了
                </button>
                <button
                  type="button"
                  className={styles.button}
                  disabled={state.busy}
                  onClick={() => onReopen(runId)}
                >
                  接着看
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
      <Group title="这个项目的" flows={listed.filter((flow) => flow.source === "project")} />
      <Group title="我自己的" flows={listed.filter((flow) => flow.source === "user")} />
      {projectOff && (
        <p className={styles.hint}>这个项目里有流程。项目还没有信任，所以没读；信任以后才会列出来。</p>
      )}
      {listed.length === 0 && !projectOff && (
        <div className={styles.none}>
          <h2>还没有流程</h2>
          <p>
            流程把一件事分成几步：谁来做、先后怎样、过了什么检查才往下走、哪里停下来问你。写成一个
            <code>.yaml</code> 文件，放进项目的 <code>.nexteda/workflows/</code> 里，这里就会列出来。
          </p>
        </div>
      )}
      {skipped.length > 0 && (
        <section>
          <h2>没有列出来的文件</h2>
          <ul>
            {skipped.map(({ file, message }) => (
              <li key={file}>
                <div>
                  <h3>{file.split(/[\\/]/).at(-1)}</h3>
                  <p>{message}</p>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}
      {dropping && (
        <StopAsk
          onAnswer={(stop) => {
            setDropping(null);
            if (stop) act({ do: "forget", runId: dropping });
          }}
        />
      )}
    </div>
  );
}

function Group({ title, flows }: { title: string; flows: WorkflowListed[] }) {
  const go = useFlowFocus((s) => s.go);
  if (flows.length === 0) return null;
  return (
    <section>
      <h2>{title}</h2>
      <ul>
        {flows.map((flow) => {
          const { broken, text } = listedSaid(flow);
          return (
            <li key={flow.id}>
              <div>
                <h3>{flow.name}</h3>
                <p>
                  {broken && <Mark kind="fail" />}
                  {text}
                </p>
              </div>
              {flow.approval && !broken && <span className={styles.aside}>跟着项目来的，你还没看过</span>}
              <button
                type="button"
                className={styles.button}
                aria-label={`${broken || flow.approval ? "先看看" : "跑"}「${flow.name}」`}
                onClick={() => go({ at: "flow", id: flow.id })}
              >
                {broken || flow.approval ? "先看看" : "跑"}
              </button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

/** 打开上次没跑完的：流程或角色后来变了，要再看一遍；打不开说为什么 */
function Reopening({
  runId,
  state,
  act,
  onAgain,
}: {
  runId: string;
  state: WorkflowsState;
  act: (action: WorkflowAction) => void;
  onAgain: () => void;
}) {
  const { listed, unfinished, checked, failed, busy } = state;
  const id = unfinished.find((run) => run.runId === runId)?.id ?? "";
  const name = listed.find((flow) => flow.id === id)?.name ?? id;
  const answer = !busy && checked?.of === runId ? checked : undefined;
  const { approval, steps, limits } = answer ?? {};
  if (approval && steps && limits)
    return (
      <FlowSetup
        flow={{
          id,
          name,
          source: "project",
          file: "",
          description: "",
          inputs: [],
          problems: [],
          steps,
          limits,
          approval,
        }}
        state={state}
        models={null}
        act={act}
        onAgree={() => act({ do: "resume", runId, digest: approval })}
      />
    );
  return (
    <div className={styles.page}>
      <FlowBar
        name={name || "没跑完的流程"}
        said={busy ? "正在打开" : answer || failed ? "打不开" : "还没打开"}
      >
        {!busy && (
          <button type="button" className={styles.button} onClick={onAgain}>
            再打开一次
          </button>
        )}
      </FlowBar>
      <div className={styles.notes}>
        <Failed state={state} />
        {answer?.problems.map((problem) => (
          <p key={problem.message} className={styles.problem}>
            <Mark kind={problem.blocking ? "fail" : "none"} />
            <span>{problemWords(problem)}</span>
          </p>
        ))}
      </div>
    </div>
  );
}
