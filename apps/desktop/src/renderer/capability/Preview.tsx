// EDA 能力页的开发态预览（#101）：由 DevRoot 在 electron-vite dev 构建里引入，生产包里没有。
// 外壳照正式界面的样子：顶栏右边是能力小标记，点开进能力页；能力页和核验面板之间能互相跳。
// 数据来自 scenarios.ts 的 mock 剧本；协议合入后换成真数据源，这个外壳随之删掉，改挂进 App。
import { type ReactNode, useEffect, useState } from "react";
import { arrowBack } from "../icon/glyphs";
import { Icon } from "../icon/Icon";
import { TitleBar } from "../shell/TitleBar";
import { BLOCKED } from "../verification/fixtures";
import type { CoverageKey, PanelView } from "../verification/model";
import { VerificationPanel } from "../verification/Panel";
import { CapabilityBadge } from "./Badge";
import { CapabilityPage } from "./Page";
import styles from "./Preview.module.css";
import { SCENARIOS } from "./scenarios";

/** 打开时先停在核验面板，演示从盲区原因跳到能力 */
const START_ON_VERIFICATION = "capabilityCoverage";

const REPORT: PanelView = { kind: "ready", report: BLOCKED };

/** 重新检测在剧本里用一个固定时长代替，真数据源接上后由它的结果决定 */
const REDETECT_MS = 1200;

type Screen =
  | { name: "verification"; focus: CoverageKey | null }
  | { name: "capability"; focus: string | null };

function Shell({ scenario, startOnVerification }: { scenario: string; startOnVerification: boolean }) {
  const [screen, setScreen] = useState<Screen>(
    startOnVerification ? { name: "verification", focus: null } : { name: "capability", focus: null },
  );
  const [detecting, setDetecting] = useState(false);
  const [checkedAt, setCheckedAt] = useState<string | null>(null);

  useEffect(() => {
    if (!detecting) return;
    const timer = setTimeout(() => {
      setDetecting(false);
      setCheckedAt(new Date().toISOString());
    }, REDETECT_MS);
    return () => clearTimeout(timer);
  }, [detecting]);

  const base = SCENARIOS[scenario] ?? SCENARIOS.capability;
  if (!base) throw new Error("没有 capability 剧本");
  const view =
    base.kind === "ready"
      ? {
          ...base,
          report: { ...base.report, checkedAt: checkedAt ?? base.report.checkedAt },
          detecting: base.detecting || detecting,
        }
      : base;

  return (
    <div className={styles.shell}>
      <TitleBar>
        <span className={styles.end}>
          <CapabilityBadge view={view} onOpen={() => setScreen({ name: "capability", focus: null })} />
        </span>
      </TitleBar>
      <main className={styles.main}>
        {screen.name === "capability" ? (
          <>
            <div className={styles.backRow}>
              <button
                type="button"
                className={styles.back}
                onClick={() => setScreen({ name: "verification", focus: null })}
              >
                <Icon glyph={arrowBack} size={20} decorative />
                核验结果
              </button>
            </div>
            <CapabilityPage
              view={view}
              coverage={BLOCKED.coverage}
              focus={screen.focus}
              onRedetect={() => setDetecting(true)}
              onOpenCoverage={(key) => setScreen({ name: "verification", focus: key })}
            />
          </>
        ) : (
          <VerificationPanel
            view={REPORT}
            nav={{
              focus: screen.focus,
              onOpenCapability: (key) => setScreen({ name: "capability", focus: key }),
            }}
          />
        )}
      </main>
    </div>
  );
}

export function capabilityPreview(name: string): ReactNode {
  const startOnVerification = name === START_ON_VERIFICATION;
  if (!startOnVerification && !(name in SCENARIOS)) return null;
  // 换剧本时整个外壳重新挂载，检测中、跳转状态不带到下一个剧本
  return (
    <Shell
      key={name}
      scenario={startOnVerification ? "capability" : name}
      startOnVerification={startOnVerification}
    />
  );
}
