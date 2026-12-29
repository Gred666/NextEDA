import { useEffect, useRef, useState } from "react";
import type { NoticesResult } from "../../shared/bridge";
import {
  type CustomWireApi,
  EFFORTS,
  type Effort,
  KEY_PAGES,
  type ModelChoice,
  PROVIDER_IDS,
  PROVIDER_LABELS,
  type ProviderId,
  parseContextWindow,
  type Settings,
  type SettingsUpdate,
  type SettingsView,
  switchProvider,
} from "../../shared/settings";
import styles from "./Settings.module.css";

const EFFORT_LABELS: Record<Effort, string> = { low: "低", medium: "中", high: "高" };
const NAMED_PROVIDERS = PROVIDER_IDS.filter((id) => id !== "custom");

interface Form {
  lead: ModelChoice;
  reviewerOn: boolean;
  reviewer: ModelChoice;
  custom: { wireApi: CustomWireApi; baseUrl: string };
  /** 这次新填的密钥；没填的不在里面，保存时保持原样 */
  keys: Partial<Record<ProviderId, string>>;
  /** 要清除的已保存密钥 */
  clear: ProviderId[];
}

const formOf = ({ settings }: SettingsView): Form => ({
  lead: settings.lead,
  reviewerOn: settings.reviewer !== undefined,
  reviewer: settings.reviewer ?? settings.lead,
  custom: settings.custom ?? { wireApi: "openai-chat-completions", baseUrl: "" },
  keys: {},
  clear: [],
});

function updateOf(form: Form): SettingsUpdate {
  const settings: Settings = { lead: form.lead };
  if (form.reviewerOn) settings.reviewer = form.reviewer;
  const usesCustom =
    form.lead.provider === "custom" || (form.reviewerOn && form.reviewer.provider === "custom");
  if (usesCustom || form.custom.baseUrl.trim() !== "") settings.custom = form.custom;
  const keys: SettingsUpdate["keys"] = {};
  for (const id of PROVIDER_IDS) {
    const typed = form.keys[id]?.trim();
    if (typed) keys[id] = typed;
    else if (form.clear.includes(id)) keys[id] = null;
  }
  return { settings, keys };
}

/** 关于：版本，和第三方许可声明（安装包里的 resources/THIRD-PARTY-NOTICES.txt；开发环境没有，照实说） */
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
    <fieldset className={styles.group}>
      <legend className={styles.legend}>关于</legend>
      <p className={styles.hint}>NextEDA{version ? ` v${version}` : ""}</p>
      {notices === null ? (
        <button type="button" className={styles.text} onClick={show}>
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
    </fieldset>
  );
}

export function SettingsDialog({
  beforeSave,
  onClose,
}: {
  /** 保存会换掉助手进程；返回假就什么都不做，框里填的留着 */
  beforeSave: () => Promise<boolean>;
  onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const busy = useRef(false);
  const [view, setView] = useState<SettingsView | null>(null);
  const [form, setForm] = useState<Form | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    let alive = true;
    window.nexteda.settings.get().then(
      (v) => {
        if (!alive) return;
        setView(v);
        setForm(formOf(v));
      },
      (e: unknown) => alive && setError(`读不到设置：${e instanceof Error ? e.message : String(e)}`),
    );
    return () => {
      alive = false;
    };
  }, []);

  // 模态：焦点留在对话框里，Esc 关闭；等表单读到再开，免得先闪一个空框
  useEffect(() => {
    const el = dialog.current;
    if (el && form && !el.open) el.showModal();
  }, [form]);

  const canStoreKeys = view?.encryption.available === true;

  async function save() {
    if (!form || saving || busy.current) return;
    busy.current = true;
    try {
      if (!(await beforeSave())) return;
      setSaving(true);
      setError(null);
      const result = await window.nexteda.settings.save(updateOf(form));
      if (result.ok) onClose();
      else setError(result.reason);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      busy.current = false;
      setSaving(false);
    }
  }

  const set = (patch: Partial<Form>) => setForm((f) => (f ? { ...f, ...patch } : f));

  return (
    <dialog ref={dialog} className={styles.dialog} aria-labelledby="settings-title" onClose={onClose}>
      <form
        className={styles.form}
        onSubmit={(e) => {
          e.preventDefault();
          void save();
        }}
      >
        <h2 id="settings-title" className={styles.title}>
          模型与密钥
        </h2>
        {form && view && (
          <>
            <fieldset className={styles.group}>
              <legend className={styles.legend}>主要模型</legend>
              <ModelFields label="主要" value={form.lead} onChange={(lead) => set({ lead })} />
            </fieldset>

            <fieldset className={styles.group}>
              <legend className={styles.legend}>独立复核</legend>
              <label className={styles.check}>
                <input
                  type="checkbox"
                  checked={form.reviewerOn}
                  onChange={(e) => set({ reviewerOn: e.target.checked })}
                />
                用不同的模型做复核（同一家的模型容易有同样的盲点）
              </label>
              {form.reviewerOn && (
                <ModelFields label="复核" value={form.reviewer} onChange={(reviewer) => set({ reviewer })} />
              )}
            </fieldset>

            <fieldset className={styles.group}>
              <legend className={styles.legend}>密钥</legend>
              {!canStoreKeys && (
                <p className={styles.hint} role="note">
                  这台机器不能加密保存密钥（{view.encryption.available ? "" : view.encryption.reason}
                  ）。可以改用环境变量， 变量名见 README。
                </p>
              )}
              {NAMED_PROVIDERS.map((id) => (
                <KeyRow key={id} id={id} view={view} form={form} disabled={!canStoreKeys} onChange={set} />
              ))}
            </fieldset>

            <fieldset className={styles.group}>
              <legend className={styles.legend}>{PROVIDER_LABELS.custom}</legend>
              <label className={styles.field}>
                <span className={styles.label}>协议</span>
                <select
                  className={styles.control}
                  value={form.custom.wireApi}
                  onChange={(e) =>
                    set({ custom: { ...form.custom, wireApi: e.target.value as CustomWireApi } })
                  }
                >
                  <option value="openai-chat-completions">OpenAI 兼容（Chat Completions）</option>
                  <option value="anthropic-messages">Anthropic 兼容（Messages）</option>
                </select>
              </label>
              <label className={styles.field}>
                <span className={styles.label}>网址</span>
                <input
                  className={styles.control}
                  value={form.custom.baseUrl}
                  placeholder="https://…/v1"
                  spellCheck={false}
                  onChange={(e) => set({ custom: { ...form.custom, baseUrl: e.target.value } })}
                />
              </label>
              <KeyRow id="custom" view={view} form={form} disabled={!canStoreKeys} onChange={set} />
            </fieldset>
          </>
        )}
        {error && (
          <p className={styles.error} role="alert">
            {error}
          </p>
        )}
        <About />
        <div className={styles.actions}>
          <button type="button" className={styles.text} onClick={() => dialog.current?.close()}>
            取消
          </button>
          <button type="submit" className={styles.primary} disabled={!form || saving}>
            保存
          </button>
        </div>
      </form>
    </dialog>
  );
}

function ModelFields({
  label,
  value,
  onChange,
}: {
  label: string;
  value: ModelChoice;
  onChange: (value: ModelChoice) => void;
}) {
  // 窗口框里留用户打的字，能读懂才写进设置；读不懂时设置里不带窗口，下面一行说怎么写（#238）
  const [windowText, setWindowText] = useState(value.contextWindow?.toString() ?? "");
  const windowBad = parseContextWindow(windowText) === "invalid";
  return (
    <>
      <div className={styles.model}>
        <label className={styles.field}>
          <span className={styles.label}>厂商</span>
          <select
            className={styles.control}
            aria-label={`${label}厂商`}
            value={value.provider}
            onChange={(e) => {
              // 窗口是上一个模型的，换厂商就清掉
              setWindowText("");
              onChange(switchProvider(value, e.target.value as ProviderId));
            }}
          >
            {PROVIDER_IDS.map((id) => (
              <option key={id} value={id}>
                {PROVIDER_LABELS[id]}
              </option>
            ))}
          </select>
        </label>
        <label className={`${styles.field} ${styles.grow}`}>
          <span className={styles.label}>模型名</span>
          <input
            className={styles.control}
            aria-label={`${label}模型名`}
            value={value.model}
            placeholder="填写厂商提供的模型名"
            spellCheck={false}
            onChange={(e) => onChange({ ...value, model: e.target.value })}
          />
        </label>
        <label className={`${styles.field} ${styles.window}`}>
          <span className={styles.label}>上下文窗口</span>
          <input
            className={styles.control}
            aria-label={`${label}上下文窗口`}
            aria-invalid={windowBad}
            aria-describedby={windowBad ? `${label}-window-error` : undefined}
            value={windowText}
            placeholder={value.provider === "custom" ? "不填按 32k" : "不填按默认"}
            inputMode="numeric"
            spellCheck={false}
            onChange={(e) => {
              setWindowText(e.target.value);
              const next = parseContextWindow(e.target.value);
              const { contextWindow: _old, ...rest } = value;
              onChange(typeof next === "number" ? { ...rest, contextWindow: next } : rest);
            }}
          />
        </label>
        <label className={`${styles.field} ${styles.fixed}`}>
          <span className={styles.label}>思考强度</span>
          <select
            className={styles.control}
            aria-label={`${label}思考强度`}
            value={value.effort}
            onChange={(e) => onChange({ ...value, effort: e.target.value as Effort })}
          >
            {EFFORTS.map((effort) => (
              <option key={effort} value={effort}>
                {EFFORT_LABELS[effort]}
              </option>
            ))}
          </select>
        </label>
      </div>
      {windowBad && (
        <p id={`${label}-window-error`} className={styles.hint} role="alert">
          上下文窗口写成 32768、32k 或 1m（k 按一千算），在 1024 到一千万之间；现在这样保存不会带上窗口。
        </p>
      )}
    </>
  );
}

function KeyRow({
  id,
  view,
  form,
  disabled,
  onChange,
}: {
  id: ProviderId;
  view: SettingsView;
  form: Form;
  disabled: boolean;
  onChange: (patch: Partial<Form>) => void;
}) {
  const saved = view.keys[id];
  const clearing = form.clear.includes(id);
  const name = id === "custom" ? "密钥" : PROVIDER_LABELS[id];
  const page = KEY_PAGES[id];
  const row = (
    <div className={styles.keyRow}>
      <label className={`${styles.field} ${styles.grow}`}>
        <span className={styles.label}>{name}</span>
        {/* 密钥框是 password，不带自动填充；已保存的不回显，留空就是保持原样 */}
        <input
          className={styles.control}
          type="password"
          autoComplete="off"
          aria-label={`${PROVIDER_LABELS[id]}密钥`}
          disabled={disabled || clearing}
          placeholder={clearing ? "保存时清除" : saved ? "已保存，留空保持不变" : "粘贴密钥"}
          value={form.keys[id] ?? ""}
          onChange={(e) => onChange({ keys: { ...form.keys, [id]: e.target.value } })}
        />
      </label>
      {saved && (
        <button
          type="button"
          className={styles.text}
          onClick={() =>
            onChange({ clear: clearing ? form.clear.filter((x) => x !== id) : [...form.clear, id] })
          }
        >
          {clearing ? "撤销清除" : "清除"}
        </button>
      )}
    </div>
  );
  if (!page) return row;
  return (
    <>
      {row}
      <p className={styles.hint}>
        <button
          type="button"
          className={styles.text}
          onClick={() => void window.nexteda.openExternal(page.url)}
        >
          {page.label}
        </button>
      </p>
    </>
  );
}
