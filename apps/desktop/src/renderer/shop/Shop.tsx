import { useEffect, useId, useState } from "react";
import type { ShopAction, ShopMarket, ShopProblem, ShopState, Withdrawn } from "../../shared/plugin-shop";
import { Technical } from "../Technical";
import styles from "./Shop.module.css";

type Do = (action: ShopAction) => void;
interface Tab {
  state: ShopState;
  busy: boolean;
  act: Do;
  /** 名字和说明里有没有要找的 */
  wanted: (one: { name: string; description: string; id: string }) => boolean;
}

/** 插件页（样稿 331-board-first.html）：市场里挑，或者加自己的；装着的能更新、停用、卸载 */
export function Shop({
  state,
  ready,
  act,
  onClose,
}: {
  state: ShopState | null;
  ready: boolean;
  act: Do;
  onClose: () => void;
}) {
  const [tab, setTab] = useState<"market" | "mine">("market");
  const [query, setQuery] = useState("");
  // 每次打开都重新读，市场里可能有了新的；助手进程换了一个（换项目、改设置）也一样
  useEffect(() => {
    if (ready) act({ do: "load" });
  }, [ready, act]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // 上面还有对话框或项目菜单时，先关的是它；在搜索框里按是清空
      const above = document.querySelector("dialog[open], :popover-open");
      if (e.key === "Escape" && !above && !(e.target instanceof HTMLInputElement)) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  const words = query.trim().toLowerCase();
  const wanted: Tab["wanted"] = (one) =>
    [one.name, one.description, one.id].some((text) => text.toLowerCase().includes(words));
  const inside = state && { state, act, wanted, busy: state.busy !== null };
  return (
    <main className={styles.shop} aria-label="插件">
      <div className={styles.top}>
        <h1>插件</h1>
        <div className={styles.tabs}>
          {(["market", "mine"] as const).map((key) => (
            <button key={key} type="button" aria-pressed={tab === key} onClick={() => setTab(key)}>
              {key === "market" ? "市场" : "我的"}
            </button>
          ))}
        </div>
        <div className={styles.end}>
          <input
            type="search"
            className={styles.field}
            placeholder="找插件"
            aria-label="找插件"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <button type="button" className={styles.link} onClick={onClose}>
            返回
          </button>
        </div>
      </div>
      <p role="status" className={styles.busy}>
        {ready ? (state?.busy ? `${state.busy}…` : "") : "助手没在运行，插件现在管不了。"}
      </p>
      {state?.failed && <Problem problem={state.failed} />}
      {inside && (tab === "market" ? <Markets {...inside} /> : <Mine {...inside} />)}
    </main>
  );
}

function Problem({ problem }: { problem: ShopProblem }) {
  return (
    <div role="alert" className={styles.problem}>
      <p>
        {problem.message}
        {problem.fix && `。${problem.fix}`}
      </p>
      <Technical detail={problem.where} />
    </div>
  );
}

function Markets({ state, busy, act, wanted }: Tab) {
  const [location, setLocation] = useState("");
  if (!state.markets) return <p className={styles.quiet}>正在读市场，要联网…</p>;
  return (
    <>
      {state.markets.map((market) => (
        <Market key={market.location} market={market} state={state} busy={busy} act={act} wanted={wanted} />
      ))}
      <Adding
        label="加一个市场"
        placeholder="目录文件的 https 地址，或放着它的文件夹"
        value={location}
        onChange={setLocation}
        busy={busy}
        onAdd={() => {
          act({ do: "addMarket", location });
          setLocation("");
        }}
      />
    </>
  );
}

function Market({ market, state, busy, act, wanted }: Tab & { market: ShopMarket }) {
  const heading = useId();
  const shown = market.entries.filter(wanted);
  return (
    <section className={styles.section} aria-labelledby={heading}>
      <header>
        <h2 id={heading}>{market.official ? "NextEDA 市场" : market.location}</h2>
        {!market.official && (
          <button
            type="button"
            className={styles.link}
            disabled={busy}
            onClick={() => act({ do: "removeMarket", location: market.location })}
          >
            去掉
          </button>
        )}
      </header>
      {market.problem && (
        <Problem
          problem={{
            ...market.problem,
            message: `${market.entries.length > 0 ? "这是上次读到的，现在读不到" : "读不到这个市场"}：${market.problem.message}`,
          }}
        />
      )}
      {market.blocked && (
        <Problem
          problem={{ ...market.blocked, message: `现在不从这个市场安装：${market.blocked.message}` }}
        />
      )}
      {market.entries.length > 0 && shown.length === 0 && <p className={styles.quiet}>没有找到。</p>}
      <ul className={styles.list}>
        {shown.map((entry) => {
          const has = state.plugins?.find((p) => p.id === entry.id);
          return (
            <li key={entry.id}>
              <div>
                <h3>{entry.name}</h3>
                <p className={styles.quiet}>{entry.description}</p>
                <p className={styles.quiet}>
                  {entry.version} · {entry.badge}
                </p>
                {entry.withdrawn && <Taken by={entry.withdrawn} />}
                {entry.needsApp && <p>要先把 NextEDA 更新到 {entry.needsApp}。</p>}
              </div>
              {has && !entry.update ? (
                <span className={styles.quiet}>已装</span>
              ) : has ? (
                <Update entry={entry} busy={busy} act={act} />
              ) : (
                !entry.withdrawn &&
                !entry.needsApp && (
                  <button
                    type="button"
                    className={styles.button}
                    disabled={busy}
                    onClick={() => act({ do: "install", market: market.location, id: entry.id })}
                  >
                    安装
                  </button>
                )
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function Taken({ by }: { by: Withdrawn }) {
  return (
    <p>
      市场撤下了它：{by.reason}
      {by.replacement && `。改用 ${by.replacement}`}
    </p>
  );
}

function Update({
  entry,
  busy,
  act,
}: {
  entry: { id: string; version: string; older: boolean; justReleased: boolean };
  busy: boolean;
  act: Do;
}) {
  const { id, older, justReleased: now } = entry;
  return (
    <span className={styles.actions}>
      {now && <span className={styles.quiet}>上架不到一天，建议明天再{older ? "退回" : "更新"}</span>}
      <button
        type="button"
        className={styles.button}
        disabled={busy}
        onClick={() => act({ do: "update", id, now })}
      >
        {older ? `退回到 ${entry.version}` : now ? "现在就更新" : `更新到 ${entry.version}`}
      </button>
    </span>
  );
}

export function Mine({ state, busy, act, wanted }: Tab) {
  const [address, setAddress] = useState("");
  const pick = async (kind: "folder" | "zip") => {
    const source = await window.nexteda.pickPlugin(kind);
    if (source) act({ do: "add", source });
  };
  const all = (state.plugins ?? []).filter(wanted);
  const listed = state.markets?.flatMap((market) => market.entries) ?? [];
  const groups = [
    { title: "自己加的", rows: all.filter((p) => !p.unpacked && !p.seeded && !p.market) },
    { title: "市场装的", rows: all.filter((p) => !p.seeded && p.market) },
    { title: "安装包带来的", rows: all.filter((p) => p.seeded) },
    { title: "没有装，直接从文件夹运行", rows: all.filter((p) => p.unpacked) },
  ];
  return (
    <>
      <section className={styles.section} aria-label="加自己的">
        <p>自己写的，或同事发来的。装之前会先告诉你它会读什么、不会做什么。</p>
        <div className={styles.actions}>
          <button type="button" className={styles.button} disabled={busy} onClick={() => void pick("folder")}>
            选文件夹
          </button>
          <button type="button" className={styles.button} disabled={busy} onClick={() => void pick("zip")}>
            选压缩包
          </button>
        </div>
        <Adding
          label="从网址装"
          placeholder="压缩包的 https 地址"
          value={address}
          onChange={setAddress}
          busy={busy}
          onAdd={() => {
            act({ do: "add", source: address });
            setAddress("");
          }}
        />
      </section>
      {state.problems.map((problem) => (
        <Problem key={problem.message + problem.where} problem={problem} />
      ))}
      {groups
        .filter(({ rows }) => rows.length > 0)
        .map(({ title, rows }) => (
          <section key={title} className={styles.section} aria-label={title}>
            <header>
              <h2>{title}</h2>
            </header>
            <ul className={styles.list}>
              {rows.map((p) => {
                const newer = listed.find((entry) => entry.id === p.id && entry.update);
                const gone = p.withdrawn?.malicious === true;
                return (
                  <li key={p.id}>
                    <div>
                      <h3>{p.name}</h3>
                      <p className={styles.quiet}>{p.description}</p>
                      <p className={styles.quiet}>
                        {[p.version, p.badge, !p.market && p.from && `来自 ${p.from}`]
                          .filter(Boolean)
                          .join(" · ")}
                      </p>
                      {p.withdrawn && <Taken by={p.withdrawn} />}
                      {p.withdrawn && !p.enabled && (
                        <p>{gone ? "它不能再用了，卸载掉。" : "它停着；看过原因还要用，就再打开。"}</p>
                      )}
                    </div>
                    {!p.unpacked && (
                      <span className={styles.actions}>
                        {newer && <Update entry={newer} busy={busy} act={act} />}
                        {!p.market && (
                          <button
                            type="button"
                            className={styles.link}
                            disabled={busy}
                            onClick={() => act({ do: "update", id: p.id, now: false })}
                          >
                            重新取一次
                          </button>
                        )}
                        <button
                          type="button"
                          className={styles.link}
                          disabled={busy}
                          onClick={() => act({ do: "uninstall", id: p.id })}
                        >
                          卸载
                        </button>
                        <button
                          type="button"
                          role="switch"
                          className={styles.switch}
                          aria-checked={p.enabled}
                          aria-label={`使用「${p.name}」`}
                          disabled={busy || gone}
                          onClick={() =>
                            act({
                              do: "switch",
                              id: p.id,
                              enabled: !p.enabled,
                              anyway: p.withdrawn !== undefined,
                            })
                          }
                        />
                      </span>
                    )}
                  </li>
                );
              })}
            </ul>
          </section>
        ))}
    </>
  );
}

function Adding({
  label,
  placeholder,
  value,
  onChange,
  busy,
  onAdd,
}: {
  label: string;
  placeholder: string;
  value: string;
  onChange: (value: string) => void;
  busy: boolean;
  onAdd: () => void;
}) {
  return (
    <form
      className={styles.adding}
      onSubmit={(e) => {
        e.preventDefault();
        onAdd();
      }}
    >
      <input
        className={styles.field}
        aria-label={label}
        placeholder={placeholder}
        value={value}
        onChange={(e) => onChange(e.target.value)}
      />
      <button type="submit" className={styles.button} disabled={busy || value.trim() === ""}>
        {label}
      </button>
    </form>
  );
}
