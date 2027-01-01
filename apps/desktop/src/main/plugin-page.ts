// 插件页面的框：桌面端给每个插件页面开一个 iframe，框里先是下面这张空页，页面的内容由界面送进去。
// 空页有自己的来源和策略，不沿用窗口的（窗口只许跑自己的脚本，插件页面的脚本都写在页面里）。
import { app, type Session } from "electron";
import { PAGE_FRAME_URL, PAGE_SCHEME } from "../shared/agent-protocol";

/** 和宿主写进页面里的那份一样（`crates/host/src/views.rs`）：什么都不加载，哪里都连不上 */
export const PAGE_CSP =
  "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; " +
  "media-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; " +
  "base-uri 'none'; form-action 'none'";

const EMPTY_PAGE = `<!doctype html><meta charset="utf-8"><script>
addEventListener("message", (event) => {
  if (event.source !== parent || typeof event.data?.html !== "string") return;
  document.open();
  document.write(event.data.html);
  document.close();
});
</script>`;

/** 插件页面要用的空页，和它够不着的网 */
export function servePluginPages(session: Session): void {
  session.protocol.handle(PAGE_SCHEME, (request) =>
    request.url === PAGE_FRAME_URL
      ? new Response(EMPTY_PAGE, {
          headers: { "content-type": "text/html; charset=utf-8", "content-security-policy": PAGE_CSP },
        })
      : new Response(null, { status: 404 }),
  );
}

/**
 * 窗口自己不上网（模型请求都在助手进程里）。插件页面的请求有它的策略拦着，WebRTC 策略管不到，能把看到的东西夹在
 * 登录名里发出去。所以装好的应用里，窗口只能走代理，代理是一个连不上的地址
 */
export async function keepOffline(session: Session): Promise<void> {
  app.on("web-contents-created", (_event, contents) => {
    contents.setWebRTCIPHandlingPolicy("disable_non_proxied_udp");
  });
  await session.setProxy({ proxyRules: "http://127.0.0.1:1", proxyBypassRules: "<-loopback>" });
}
