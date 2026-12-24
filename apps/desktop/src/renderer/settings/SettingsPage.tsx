import { type ReactNode, useEffect, useRef, useState } from "react";
import type { NoticesResult } from "../../shared/bridge";
import {
  type CustomWireApi,
  DEFAULT_MODELS,
  isConnected,
  KEY_ENV,
  KEY_PAGES,
  type ModelChoice,
  modelLabel,
  PROVIDER_IDS,
  PROVIDER_LABELS,
  PROVIDER_SHORT,
  type ProviderId,
  parseContextWindow,
  type SaveResult,
  type SettingsUpdate,
  type SettingsView,
  switchProvider,
  type Theme,
} from "../../shared/settings";
import { ModelList } from "../composer/ModelList";
import { Seg } from "../composer/Seg";
import type { GuideActionId, GuideStep } from "../guide/steps";
import { Mark } from "../Mark";
import { Technical } from "../Technical";
import styles from "./Settings.module.css";

const PAGES = ["模型", "工具", "外观", "项目", "关于"] as const;
type Page = (typeof PAGES)[number];

type Save = (update: SettingsUpdate) => Promise<SaveResult>;

export function SettingsPage({
  view,
  save,
  focus,
  eda,
  onEdaAction,
  onClose,
}: {
  view: SettingsView;
  save: Save;
  /** 打开时展开哪一家 */
  focus?: ProviderId | undefined;
  eda: GuideStep;
  onEdaAction: (id: GuideActionId) => void;
  onClose: () => void;
}) {
  const [page, setPage] = useState<Page>("模型");
  const back = useRef<HTMLButtonElement>(null);
  const close = useRef(onClose);
  close.current = onClose;
  // 整页：焦点进来落在「返回」上，Esc 回去
  useEffect(() => {
    back.current?.focus();
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && !e.defaultPrevented && close.current();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  return (
    <section className={styles.screen} aria-label="设置">
      <div className={styles.frame}>
        <nav className={styles.nav} aria-label="设置分类">
          {PAGES.map((name) => (
            <button
              key={name}
              type="button"
              aria-current={name === page ? "page" : undefined}
              onClick={() => setPage(name)}
            >
              {name}
            </button>
          ))}
        </nav>
        <div className={styles.page}>
          <header className={styles.head}>
            <h2>{page}</h2>
            <button ref={back} type="button" className={styles.quiet} onClick={onClose}>
              返回
            </button>
          </header>
          {page === "模型" && <Models view={view} save={save} focus={focus} />}
          {page === "工具" && (
            <Tools
              eda={eda}
              onAction={(id) => {
                onEdaAction(id);
                // 授权卡发在对话里，对话框挡着就看不见
                if (id === "authorize") onClose();
              }}
            />
          )}
          {page === "外观" && <Appearance view={view} save={save} />}
          {page === "项目" && <Projects />}
          {page === "关于" && <About />}
        </div>
      </div>
    </section>
  );
}

function Projects() {
  const [root, setRoot] = useState("");
  useEffect(() => {
    void window.nexteda.project.root().then(setRoot);
  }, []);
  return (
    <section className={styles.line} aria-label="默认位置">
      <div className={styles.top}>
        <h3>默认位置</h3>
        <span />
        <button
          type="button"
          className={styles.quiet}
          onClick={() => void window.nexteda.project.chooseRoot().then(setRoot)}
        >
          换一个
        </button>
      </div>
      <p className={styles.path}>{root}</p>
    </section>
  );
}

/** 一行：名字、现状、一个按钮；点开才有要填的东西 */
function Row({
  name,
  state,
  action,
  open,
  onToggle,
  children,
}: {
  name: string;
  state: string;
  action: string;
  open: boolean;
  onToggle: () => void;
  children: ReactNode;
}) {
  return (
    <section className={styles.line} aria-label={name}>
      <div className={styles.top}>
        <h3>{name}</h3>
        <span>{state}</span>
        <button type="button" className={styles.quiet} aria-expanded={open} onClick={onToggle}>
          {open ? "收起" : action}
        </button>
      </div>
      <div className={`${styles.more} ${open ? styles.open : ""}`} inert={!open}>
        <div>{children}</div>
      </div>
    </section>
  );
}

function Models({ view, save, focus }: { view: SettingsView; save: Save; focus: ProviderId | undefined }) {
  const [open, setOpen] = useState<ProviderId | "reviewer" | null>(focus ?? null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const commit = async (update: SettingsUpdate) => {
    setError(null);
    const result = await save(update);
    if (!result.ok) setError(result.reason);
    return result.ok;
  };
  const toggle = (id: ProviderId | "reviewer") => {
    setError(null);
    setOpen((was) => (was === id ? null : id));
  };
  const { lead, reviewer } = view.settings;
  const setReviewer = (next: ModelChoice | undefined) => {
    const { reviewer: _old, ...rest } = view.settings;
    void commit({ settings: next ? { ...rest, reviewer: next } : rest, keys: {} });
    setOpen(null);
  };
  // 电脑里现成的密钥：点了才用。现在选着的那家没法用时，顺便换到这一家
  const enableEnv = (id: ProviderId) => {
    const { settings } = view;
    const lead =
      !isConnected(view, settings.lead.provider) && DEFAULT_MODELS[id]
        ? switchProvider(settings.lead, id)
        : settings.lead;
    const useEnvKeys = [...(settings.useEnvKeys ?? []), id];
    void commit({ settings: { ...settings, lead, useEnvKeys }, keys: {} });
  };
  const offered = (id: ProviderId) =>
    view.envKeys[id] && !view.envInUse[id] && !view.keys[id] && id !== "custom";
  return (
    <>
      {!view.encryption.available && (
        <p className={styles.hint} role="note">
          这台机器不能加密保存密钥（{view.encryption.reason}）。可以改用环境变量，变量名见 README。
        </p>
      )}
      {PROVIDER_IDS.map((id) => (
        <Row
          key={id}
          name={PROVIDER_SHORT[id]}
          state={isConnected(view, id) ? "已连接" : offered(id) ? `电脑里有 ${KEY_ENV[id]}` : ""}
          action={isConnected(view, id) ? "管理" : offered(id) ? "使用" : "连接"}
          open={open === id}
          onToggle={() => (offered(id) ? enableEnv(id) : toggle(id))}
        >
          <Provider id={id} view={view} commit={commit} onDone={() => setOpen(null)} />
          {open === id && error && (
            <p className={styles.error} role="alert">
              {error}
            </p>
          )}
        </Row>
      ))}
      <h2 className={styles.section}>复核</h2>
      <Row
        name="复核用的模型"
        state={reviewer ? modelLabel(reviewer.model) : "和对话用的一样"}
        action="更换"
        open={open === "reviewer"}
        onToggle={() => toggle("reviewer")}
      >
        <div className={styles.picker}>
          <button type="button" className={styles.link} onClick={() => setReviewer(undefined)}>
            和对话用的一样
          </button>
          {open === "reviewer" && PROVIDER_IDS.some((p) => isConnected(view, p)) && (
            <ModelList
              view={view}
              current={reviewer}
              query={query}
              onQuery={setQuery}
              onPick={(c) => setReviewer({ ...c, effort: reviewer?.effort ?? lead.effort })}
              onConnect={toggle}
            />
          )}
        </div>
      </Row>
      {open !== "reviewer" && open === null && error && (
        <p className={styles.error} role="alert">
          {error}
        </p>
      )}
    </>
  );
}

/** 一家的密钥；兼容接口另外要地址和模型名 */
function Provider({
  id,
  view,
  commit,
  onDone,
}: {
  id: ProviderId;
  view: SettingsView;
  commit: (update: SettingsUpdate) => Promise<boolean>;
  onDone: () => void;
}) {
  const { settings } = view;
  const custom = id === "custom";
  const mine = settings.lead.provider === id ? settings.lead : undefined;
  const [key, setKey] = useState("");
  const [wireApi, setWireApi] = useState<CustomWireApi>(
    settings.custom?.wireApi ?? "openai-chat-completions",
  );
  const [baseUrl, setBaseUrl] = useState(settings.custom?.baseUrl ?? "");
  const [model, setModel] = useState(mine?.model ?? "");
  const [windowText, setWindowText] = useState(mine?.contextWindow?.toString() ?? "");
  const [busy, setBusy] = useState(false);
  const windowSize = parseContextWindow(windowText);
  const saved = view.keys[id];
  const connected = isConnected(view, id);
  const page = KEY_PAGES[id];

  const connect = async () => {
    const keys: SettingsUpdate["keys"] = key.trim() ? { [id]: key.trim() } : {};
    let lead = settings.lead;
    if (custom) {
      const window = typeof windowSize === "number" ? { contextWindow: windowSize } : {};
      lead = { provider: id, model: model.trim(), effort: lead.effort, ...window };
    } else if (!isConnected(view, lead.provider) && DEFAULT_MODELS[id]) {
      // 现在选着的那家还没法用：连上哪家就用哪家
      lead = switchProvider(lead, id);
    }
    const next = { ...settings, lead, ...(custom ? { custom: { wireApi, baseUrl } } : {}) };
    setBusy(true);
    const ok = await commit({ settings: next, keys });
    setBusy(false);
    if (ok) {
      setKey("");
      onDone();
    }
  };

  return (
    <form
      className={styles.fields}
      onSubmit={(e) => {
        e.preventDefault();
        void connect();
      }}
    >
      {custom && (
        <>
          <label>
            协议
            <select value={wireApi} onChange={(e) => setWireApi(e.target.value as CustomWireApi)}>
              <option value="openai-chat-completions">OpenAI 兼容</option>
              <option value="anthropic-messages">Anthropic 兼容</option>
            </select>
          </label>
          <label>
            接口地址
            <input
              value={baseUrl}
              placeholder="https://…/v1"
              spellCheck={false}
              onChange={(e) => setBaseUrl(e.target.value)}
            />
          </label>
          <label>
            模型名
            <input value={model} spellCheck={false} onChange={(e) => setModel(e.target.value)} />
          </label>
          <label>
            上下文窗口
            <input
              value={windowText}
              placeholder="不填按 32k"
              spellCheck={false}
              aria-invalid={windowSize === "invalid"}
              onChange={(e) => setWindowText(e.target.value)}
            />
          </label>
          {windowSize === "invalid" && (
            <p className={styles.error} role="alert">
              写成 32768、32k 或 1m，在 1024 到一千万之间。
            </p>
          )}
        </>
      )}
      <div className={styles.keyRow}>
        {/* 已保存的密钥不回显，留空就是保持原样 */}
        <input
          type="password"
          autoComplete="off"
          aria-label={`${PROVIDER_LABELS[id]}密钥`}
          disabled={!view.encryption.available}
          placeholder={saved ? "已保存，粘贴新的可以替换" : "粘贴密钥"}
          value={key}
          onChange={(e) => setKey(e.target.value)}
        />
        <button
          type="submit"
          className={styles.primary}
          disabled={busy || windowSize === "invalid" || (!custom && key.trim() === "")}
        >
          {custom ? "保存" : connected ? "替换" : "连接"}
        </button>
      </div>
      <p className={styles.hint}>
        {page && (
          <button
            type="button"
            className={styles.link}
            onClick={() => void window.nexteda.openExternal(page.url)}
          >
            {page.label}
          </button>
        )}
        密钥只加密存在这台电脑上。
      </p>
      {view.envInUse[id] && !saved && (
        <button
          type="button"
          className={styles.link}
          onClick={() => {
            const useEnvKeys = (settings.useEnvKeys ?? []).filter((p) => p !== id);
            void commit({ settings: { ...settings, useEnvKeys }, keys: {} });
          }}
        >
          不再使用电脑里的 {KEY_ENV[id]}
        </button>
      )}
      {saved && (
        <button
          type="button"
          className={styles.link}
          onClick={() => void commit({ settings, keys: { [id]: null } })}
        >
          删除保存的密钥
        </button>
      )}
    </form>
  );
}

function Tools({ eda, onAction }: { eda: GuideStep; onAction: (id: GuideActionId) => void }) {
  return (
    <section className={styles.line} aria-label={eda.title}>
      <div className={styles.top}>
        <h3>{eda.title}</h3>
        <Mark kind={eda.mark === "none" ? "warn" : eda.mark} />
      </div>
      <p className={styles.hint}>{eda.text}</p>
      <Technical detail={eda.detail} />
      {eda.actions.length > 0 && (
        <div className={styles.buttons}>
          {eda.actions.map((a) => (
            <button
              key={a.id}
              type="button"
              className={a.primary ? styles.primary : styles.quiet}
              onClick={() => onAction(a.id)}
            >
              {a.label}
            </button>
          ))}
        </div>
      )}
    </section>
  );
}

function Appearance({ view, save }: { view: SettingsView; save: Save }) {
  return (
    <div className={styles.look}>
      <span>主题</span>
      <Seg<Theme>
        label="主题"
        options={[
          { value: "system", label: "跟随系统" },
          { value: "light", label: "亮" },
          { value: "dark", label: "暗" },
        ]}
        value={view.settings.theme ?? "system"}
        onPick={(theme) => void save({ settings: { ...view.settings, theme }, keys: {} })}
      />
    </div>
  );
}

/** 版本，和第三方许可声明（安装包里的 resources/THIRD-PARTY-NOTICES.txt；开发环境没有，照实说） */
function About() {
  const [version, setVersion] = useState<string | null>(null);
  const [notices, setNotices] = useState<NoticesResult | "loading" | null>(null);
  useEffect(() => {
    window.nexteda.appInfo().then(
      (i) => setVersion(i.version),
      () => setVersion(null),
    );
  }, []);
  const show = () => {
    setNotices("loading");
    window.nexteda
      .notices()
      .then(setNotices, (e: unknown) =>
        setNotices({ state: "missing", reason: e instanceof Error ? e.message : String(e) }),
      );
  };
  return (
    <>
      <p>NextEDA{version ? ` v${version}` : ""}</p>
      {notices === null ? (
        <button type="button" className={styles.link} onClick={show}>
          查看第三方许可声明
        </button>
      ) : notices === "loading" ? (
        <p className={styles.hint}>正在读取…</p>
      ) : notices.state === "found" ? (
        <textarea className={styles.notices} readOnly value={notices.text} aria-label="第三方许可声明" />
      ) : (
        <p className={styles.hint} role="note">
          没有找到第三方许可声明：{notices.reason}
        </p>
      )}
    </>
  );
}
