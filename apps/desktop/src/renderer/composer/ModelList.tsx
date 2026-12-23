import {
  BUILTIN_MODELS,
  isConnected,
  type ModelChoice,
  modelLabel,
  PROVIDER_IDS,
  PROVIDER_SHORT,
  type ProviderId,
  type SettingsView,
  switchProvider,
} from "../../shared/settings";
import { check } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import styles from "./Composer.module.css";

/**
 * 搜索框加按已连接厂商分组的模型。列表里没有的型号直接打在搜索框里用。
 * 一家都没连接时直接列厂商，点了去设置里填密钥。
 */
export function ModelList({
  view,
  current,
  query,
  onQuery,
  onPick,
  onConnect,
}: {
  view: SettingsView;
  current: ModelChoice | undefined;
  query: string;
  onQuery: (query: string) => void;
  onPick: (choice: ModelChoice) => void;
  onConnect: (provider: ProviderId) => void;
}) {
  const connected = PROVIDER_IDS.filter((p) => isConnected(view, p));
  if (connected.length === 0)
    return (
      <div className={styles.scroll}>
        <div className={styles.group}>连接一家模型</div>
        {PROVIDER_IDS.map((p) => (
          <button key={p} type="button" className={styles.option} onClick={() => onConnect(p)}>
            <span>{PROVIDER_SHORT[p]}</span>
          </button>
        ))}
      </div>
    );

  const typed = query.trim();
  const wanted = typed.toLowerCase();
  const base = current ?? view.settings.lead;
  const choose = (provider: ProviderId, model: string): ModelChoice => {
    if (base.provider === provider && base.model === model) return base;
    // 上下文窗口是上一个模型的，换模型不带过去
    const { contextWindow: _old, ...rest } = switchProvider(base, provider);
    return { ...rest, model };
  };
  const groups = connected.map((provider) => {
    const known = [...BUILTIN_MODELS[provider]];
    for (const c of [view.settings.lead, view.settings.reviewer])
      if (c?.provider === provider && !known.includes(c.model)) known.push(c.model);
    const models = known.filter((m) => `${m} ${modelLabel(m)}`.toLowerCase().includes(wanted));
    return { provider, models, typed: typed !== "" && !/[\s#]/.test(typed) && !known.includes(typed) };
  });
  return (
    <>
      <input
        type="search"
        className={styles.search}
        aria-label="搜索模型"
        placeholder="搜索或输入型号"
        value={query}
        onChange={(e) => onQuery(e.target.value)}
      />
      <hr />
      <div className={styles.scroll}>
        {groups.map(({ provider, models, typed: offer }) =>
          models.length === 0 && !offer && typed !== "" ? null : (
            <fieldset key={provider} className={styles.models}>
              <legend className={styles.group}>{PROVIDER_SHORT[provider]}</legend>
              {models.map((model) => {
                const on = current?.provider === provider && current.model === model;
                return (
                  <button
                    key={model}
                    type="button"
                    className={styles.option}
                    aria-pressed={on}
                    onClick={() => onPick(choose(provider, model))}
                  >
                    <span>{modelLabel(model)}</span>
                    {on && <Icon glyph={check} size={16} decorative />}
                  </button>
                );
              })}
              {offer && (
                <button
                  type="button"
                  className={styles.option}
                  onClick={() => onPick(choose(provider, typed))}
                >
                  <span>用 {typed}</span>
                </button>
              )}
            </fieldset>
          ),
        )}
      </div>
    </>
  );
}
