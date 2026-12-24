import { useId, useRef, useState } from "react";
import {
  EFFORT_LABELS,
  EFFORTS,
  isConnected,
  type ModelChoice,
  modelLabel,
  PROVIDER_IDS,
  PROVIDER_SHORT,
  type ProviderId,
  parseContextWindow,
  type Settings,
  type SettingsView,
} from "../../shared/settings";
import { tokens, type Usage } from "../chat/usage";
import styles from "./Composer.module.css";
import { ModelList } from "./ModelList";
import { onOpening } from "./popover";
import { Seg } from "./Seg";

export interface ModelControlsProps {
  /** 设置还没读到时是 null */
  view: SettingsView | null;
  usage: Usage | undefined;
  onSave: (settings: Settings) => void;
  /** 打开设置的模型页，可以直接展开某一家 */
  onConnect: (provider?: ProviderId) => void;
  /** 保存没成功的原因 */
  error: string | null;
}

const WINDOWS = ["", "256k", "512k", "1m"];

/** 输入框下面发送按钮左边的两样：上下文圆环、「模型名 强度」。首页和对话里是同一个组件 */
export function ModelControls({ view, usage, onSave, onConnect, error }: ModelControlsProps) {
  return (
    <>
      <ContextRing usage={usage} window={view?.settings.lead.contextWindow} />
      <ModelButton view={view} onSave={onSave} onConnect={onConnect} error={error} />
    </>
  );
}

function ModelButton({ view, onSave, onConnect, error }: Omit<ModelControlsProps, "usage">) {
  const id = useId();
  const button = useRef<HTMLButtonElement>(null);
  const pop = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState("");
  const lead = view?.settings.lead;
  const ready = view !== null && lead !== undefined && isConnected(view, lead.provider);
  const save = (next: ModelChoice) => view && onSave({ ...view.settings, lead: next });
  const connect = (provider?: ProviderId) => {
    pop.current?.hidePopover();
    onConnect(provider);
  };
  const windows = lead?.contextWindow;
  const sizes = WINDOWS.map((t) => {
    const value = parseContextWindow(t);
    return { value: value === "invalid" ? undefined : value, label: t === "" ? "自动" : t.toUpperCase() };
  });
  // 别处填的数（比如兼容接口里手填的）也要在条上看得见
  if (windows !== undefined && !sizes.some((s) => s.value === windows))
    sizes.push({ value: windows, label: tokens(windows) });
  return (
    <>
      <button
        ref={button}
        type="button"
        className={styles.control}
        popoverTarget={id}
        aria-haspopup="dialog"
        aria-label={
          ready ? `模型：${modelLabel(lead.model)}，思考强度${EFFORT_LABELS[lead.effort]}` : "选择模型"
        }
        title={ready ? `${PROVIDER_SHORT[lead.provider]} ${lead.model}` : undefined}
      >
        {ready ? (
          <>
            <b>{modelLabel(lead.model)}</b>
            <span>{EFFORT_LABELS[lead.effort]}</span>
          </>
        ) : (
          <b>选择模型</b>
        )}
      </button>
      <div
        ref={pop}
        id={id}
        popover="auto"
        role="dialog"
        aria-label="模型"
        className={styles.pop}
        onBeforeToggle={onOpening(button.current)}
        onToggle={(e) => {
          if ((e.nativeEvent as ToggleEvent).newState !== "open") return;
          setQuery("");
          e.currentTarget.querySelector("input")?.focus();
        }}
      >
        {view && lead && (
          <>
            <ModelList
              view={view}
              current={ready ? lead : undefined}
              query={query}
              onQuery={setQuery}
              onPick={save}
              onConnect={connect}
            />
            {ready && (
              <>
                <hr />
                <div className={styles.tune}>
                  <span>思考强度</span>
                  <Seg
                    label="思考强度"
                    options={EFFORTS.map((value) => ({ value, label: EFFORT_LABELS[value] }))}
                    value={lead.effort}
                    onPick={(effort) => save({ ...lead, effort })}
                  />
                  <span>上下文</span>
                  <Seg
                    label="上下文"
                    options={sizes}
                    value={windows}
                    onPick={(value) => {
                      const { contextWindow: _old, ...rest } = lead;
                      save(value === undefined ? rest : { ...rest, contextWindow: value });
                    }}
                  />
                </div>
              </>
            )}
            {error && (
              <p role="alert" className={styles.problem}>
                {error}
              </p>
            )}
            {PROVIDER_IDS.some((p) => isConnected(view, p)) && (
              <>
                <hr />
                <button type="button" className={styles.option} onClick={() => connect()}>
                  连接更多模型
                </button>
              </>
            )}
          </>
        )}
      </div>
    </>
  );
}

/** 16 px 的圆环：知道上限才有进度；点开看用了多少、缓存命中和这次的输入输出 */
function ContextRing({ usage, window: limit }: { usage: Usage | undefined; window: number | undefined }) {
  const id = useId();
  const button = useRef<HTMLButtonElement>(null);
  const used = usage?.context;
  const percent = used !== undefined && limit ? Math.min(100, (used / limit) * 100) : 0;
  const usedText = used === undefined ? "0" : tokens(used);
  return (
    <>
      <button
        ref={button}
        type="button"
        className={`${styles.control} ${styles.ringButton}`}
        popoverTarget={id}
        aria-haspopup="dialog"
        aria-label={limit ? `上下文：已用 ${usedText}，上限 ${tokens(limit)}` : `上下文：已用 ${usedText}`}
        title="上下文"
      >
        <svg className={styles.ring} viewBox="0 0 16 16" width="16" height="16" aria-hidden="true">
          <circle cx="8" cy="8" r="6" />
          {percent > 0 && (
            <circle
              cx="8"
              cy="8"
              r="6"
              pathLength="100"
              strokeDasharray="100"
              strokeDashoffset={100 - percent}
            />
          )}
        </svg>
      </button>
      <div
        id={id}
        popover="auto"
        role="dialog"
        aria-label="上下文用量"
        className={`${styles.pop} ${styles.meter}`}
        onBeforeToggle={onOpening(button.current)}
      >
        <h3>
          上下文
          <span>{limit ? `${usedText} / ${tokens(limit)}` : usedText}</span>
        </h3>
        {limit !== undefined && (
          <div className={styles.gauge} aria-hidden="true">
            <i style={{ width: `${percent}%` }} />
          </div>
        )}
        {usage && (
          <dl>
            <dt>缓存命中</dt>
            <dd>
              {usage.cacheBase > 0 ? `${Math.round((usage.cacheRead / usage.cacheBase) * 100)}%` : "未知"}
            </dd>
            <dt>打开后累计输入</dt>
            <dd>{tokens(usage.input)}</dd>
            <dt>打开后累计输出</dt>
            <dd>{tokens(usage.output)}</dd>
          </dl>
        )}
      </div>
    </>
  );
}
