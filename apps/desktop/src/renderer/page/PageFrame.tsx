import { useEffect, useRef, useState } from "react";
import { PAGE_FRAME_URL, type PageResult } from "../../shared/agent-protocol";
import type { PageLink } from "../chat/useAgentChat";
import { Mark } from "../Mark";
import styles from "./PageFrame.module.css";
import { PageBridge } from "./page-bridge";

/** 插件画的一页，关在自己的框里；框外写明是谁画的，它冒充不了桌面端自己的卡片和结论 */
export function PageFrame({
  uri,
  title,
  by,
  shown,
  link,
  offline,
  onAuthorize,
}: {
  uri: string;
  title: string;
  by: string;
  shown: PageResult | undefined;
  link: PageLink;
  offline: boolean;
  /** 插件的工具还没授权时给：页面自己的工具要授权了才调得动 */
  onAuthorize?: (() => void) | undefined;
}) {
  const frame = useRef<HTMLIFrameElement>(null);
  const bridge = useRef<PageBridge | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const latest = useRef(shown);
  latest.current = shown;

  // 助手进程换过一次，页面也重新开：旧的那个问它的话没人回了
  useEffect(() => {
    const element = frame.current;
    if (offline || !element) return;
    const post = (message: unknown) => element.contentWindow?.postMessage(message, "*");
    const made = new PageBridge(uri, { post, call: link.call, context: pageContext });
    made.show(latest.current);
    bridge.current = made;
    let html: string | undefined;
    let empty = false;
    const fill = () => {
      if (!empty || html === undefined) return;
      empty = false;
      post({ html });
    };
    const loaded = () => {
      element.removeEventListener("load", loaded);
      empty = true;
      fill();
    };
    element.addEventListener("load", loaded);
    element.src = PAGE_FRAME_URL;
    const unlisten = link.desk.listen(uri, (reply) => {
      if (reply.type === "page/answer") {
        made.answered(reply);
        return;
      }
      setProblem(reply.error ?? null);
      html = reply.html;
      fill();
    });
    const hear = (event: MessageEvent) => {
      if (event.source === element.contentWindow) made.heard(event.data);
    };
    window.addEventListener("message", hear);
    const dark = window.matchMedia("(prefers-color-scheme: dark)");
    const themed = () => made.contextChanged();
    dark.addEventListener("change", themed);
    link.open(uri);
    return () => {
      made.close();
      unlisten();
      element.removeEventListener("load", loaded);
      window.removeEventListener("message", hear);
      dark.removeEventListener("change", themed);
      bridge.current = null;
    };
  }, [uri, link, offline]);

  useEffect(() => bridge.current?.show(shown), [shown]);

  return (
    <div className={styles.page}>
      <p className={styles.by}>
        {problem ? (
          <span role="alert">
            <Mark kind="fail" /> 打不开这一页：{problem}
          </span>
        ) : (
          `这一页由插件「${by}」画`
        )}
        {onAuthorize && !problem && (
          <button type="button" className={styles.authorize} onClick={onAuthorize}>
            还没授权，它自己的工具用不了：授权
          </button>
        )}
      </p>
      <iframe ref={frame} className={styles.frame} title={title} sandbox="allow-scripts" />
    </div>
  );
}

/** 标准里的颜色和字体名（MCP Apps「Theming」）对上我们自己的令牌 */
const VARIABLES = {
  "--color-background-primary": "--color-surface",
  "--color-background-secondary": "--color-surface-container",
  "--color-background-tertiary": "--color-surface-container-high",
  "--color-background-inverse": "--color-primary",
  "--color-text-primary": "--color-on-surface",
  "--color-text-secondary": "--color-on-surface-variant",
  "--color-text-tertiary": "--color-on-surface-muted",
  "--color-text-inverse": "--color-on-primary",
  "--color-text-success": "--color-pass",
  "--color-text-warning": "--color-insufficient",
  "--color-text-danger": "--color-fail",
  "--color-border-primary": "--color-outline",
  "--color-border-secondary": "--color-outline-variant",
  "--color-ring-primary": "--color-accent",
  "--font-sans": "--font-sans",
  "--font-mono": "--font-mono",
  "--border-radius-sm": "--radius-xs",
  "--border-radius-md": "--radius-sm",
  "--border-radius-lg": "--radius-md",
} as const;

function pageContext(): Record<string, unknown> {
  const ours = getComputedStyle(document.documentElement);
  return {
    theme: window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light",
    styles: {
      variables: Object.fromEntries(
        Object.entries(VARIABLES).map(([name, token]) => [name, ours.getPropertyValue(token).trim()]),
      ),
    },
    displayMode: "inline",
    availableDisplayModes: ["inline"],
    locale: "zh-CN",
    platform: "desktop",
  };
}
