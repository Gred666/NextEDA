import { useState } from "react";
import { explainProblem } from "../../shared/problem";
import {
  FIRST_RUN_PROVIDERS,
  type FirstRunProvider,
  KEY_ENV,
  KEY_PAGES,
  leadFor,
  PROVIDER_LABELS,
  type SettingsView,
} from "../../shared/settings";
import { Technical } from "../Technical";
import styles from "./Guide.module.css";

/** 第一次使用：选一家模型、填它的密钥。存好后主程就用这一家 */
export function KeySetup({ view, onSaved }: { view: SettingsView; onSaved: () => void }) {
  const [provider, setProvider] = useState<FirstRunProvider | null>(null);
  const [key, setKey] = useState("");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const page = provider ? KEY_PAGES[provider] : undefined;

  async function save() {
    if (!provider || !key.trim() || saving) return;
    setSaving(true);
    setError(null);
    try {
      const lead = leadFor(provider, view.settings.lead);
      const result = await window.nexteda.settings.save({
        settings: { ...view.settings, lead },
        keys: { [provider]: key.trim() },
      });
      if (result.ok) onSaved();
      else setError(result.reason);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setSaving(false);
    }
  }

  const problem = error === null ? null : explainProblem(error);
  return (
    <form
      className={styles.setup}
      onSubmit={(e) => {
        e.preventDefault();
        void save();
      }}
    >
      <fieldset className={styles.providers}>
        <legend className={styles.title}>模型厂商</legend>
        {FIRST_RUN_PROVIDERS.map((id) => (
          <label key={id} className={styles.provider}>
            <input
              type="radio"
              name="first-run-provider"
              checked={provider === id}
              onChange={() => {
                // 换了一家，打到一半的密钥不带过去
                setProvider(id);
                setKey("");
                setError(null);
              }}
            />
            {PROVIDER_LABELS[id]}
          </label>
        ))}
      </fieldset>
      {provider &&
        (view.encryption.available ? (
          <div className={styles.keyLine}>
            <input
              className={styles.key}
              type="password"
              autoComplete="off"
              aria-label={`${PROVIDER_LABELS[provider]}密钥`}
              placeholder="粘贴密钥"
              value={key}
              onChange={(e) => setKey(e.target.value)}
            />
            <button type="submit" className={styles.solid} disabled={!key.trim() || saving}>
              开始用
            </button>
            {page && (
              <button
                type="button"
                className={styles.link}
                onClick={() => void window.nexteda.openExternal(page.url)}
              >
                {page.label}
              </button>
            )}
          </div>
        ) : (
          <p className={styles.text} role="note">
            这台电脑不能加密保存密钥（{view.encryption.reason}）。把密钥设到环境变量 {KEY_ENV[provider]}{" "}
            后重新打开 NextEDA。
          </p>
        ))}
      {problem && (
        <div role="alert">
          <p>没有存成。{problem.text}</p>
          <Technical detail={problem.detail} />
        </div>
      )}
    </form>
  );
}
