import { execFileSync } from "node:child_process";
import { createSocket } from "node:dgram";
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { rm } from "node:fs/promises";
import { type AddressInfo, createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  type ElectronApplication,
  expect,
  type Frame,
  type Locator,
  type Page,
  test,
} from "@playwright/test";
import { decodePng } from "../../../packages/agent-runtime/src/png";
import { type Gateway, startGateway } from "./gateway";
import { launchApp } from "./launch";
import { realBoard, realSheet, tiled, withoutParts } from "./sheets";

// 打开项目文件夹、连真实的 nexteda-host、信任、决策卡（#229）。宿主程序用仓库里编出来的（cargo build -p nexteda-host），
// 没编的话整个文件跳过；工具调用由本机假网关按「工具 <名字> <JSON>」脚本化。
const SHOTS = process.env.NEXTEDA_SCREENSHOTS;
const SCHEME = process.env.NEXTEDA_SCHEME === "dark" ? "dark" : "light";
const REPO = join(__dirname, "..", "..", "..");
const HOST_BIN =
  process.env.NEXTEDA_HOST_BIN ??
  join(REPO, "target", "debug", process.platform === "win32" ? "nexteda-host.exe" : "nexteda-host");

/** 随程序带的插件，按发布时的样子拼好（有的要编译，仓库里没有） */
const PLUGINS = existsSync(HOST_BIN)
  ? execFileSync(process.execPath, [join(REPO, "scripts", "build-plugins.mjs")], { encoding: "utf8" }).trim()
  : "";

test.skip(!existsSync(HOST_BIN), `没有宿主程序 ${HOST_BIN}：先 cargo build -p nexteda-host`);

test.setTimeout(90_000); // 冷启动的宿主和 Defender 扫描在 CI 上要几秒
const apps = new Set<ElectronApplication>();
let gateway: Gateway;
let userData: string;
let project: string;

test.beforeEach(async () => {
  gateway = await startGateway();
  userData = mkdtempSync(join(tmpdir(), "nexteda-hostud-"));
  project = mkdtempSync(join(tmpdir(), "nexteda-hostproj-"));
  mkdirSync(join(project, "hardware", "board1"), { recursive: true });
  writeFileSync(join(project, "project.md"), "# 测试板\n");
  writeFileSync(join(project, "hardware", "board1", "board.txt"), "rev1\n");
});
// biome-ignore lint/correctness/noEmptyPattern: Playwright 要求钩子的第一个参数是对象解构
test.afterEach(async ({}, testInfo) => {
  // 失败了把对话栏里的文字打到日志里：CI 上看不到界面，靠它判断卡在哪一步
  if (testInfo.status !== testInfo.expectedStatus) {
    for (const app of apps) {
      const text = await app
        .windows()[0]
        ?.getByRole("region", { name: "和 NextEDA 团队对话" })
        .textContent({ timeout: 2000 })
        .catch(() => null);
      const bar = await app
        .windows()[0]
        ?.getByRole("banner")
        .textContent({ timeout: 2000 })
        .catch(() => null);
      console.log(`[${testInfo.title}] 顶栏：${bar}\n对话栏：${text}`);
    }
  }
  // 测试中途失败时应用还开着，先关掉，免得清理目录时被占住
  for (const app of apps) await app.close().catch(() => {});
  apps.clear();
  await gateway.close();
  await rm(userData, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  await rm(project, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
});

async function launch(
  extraEnv: Record<string, string> = {},
): Promise<{ app: ElectronApplication; page: Page }> {
  const env = {
    ...process.env,
    ANTHROPIC_API_KEY: "sk-ant-e2e-host-0123456789",
    NEXTEDA_BASE_URL: gateway.url,
    NEXTEDA_HOST_BIN: HOST_BIN,
    NEXTEDA_PLUGINS_DIR: PLUGINS,
    ...extraEnv,
  } as Record<string, string>;
  delete env.NEXTEDA_PROJECT_DIR;
  delete env.NEXTEDA_TRUST;
  const app = await launchApp(userData, env, ["--force-device-scale-factor=1"]);
  apps.add(app);
  const page = await app.firstWindow();
  if (SHOTS) {
    mkdirSync(SHOTS, { recursive: true });
    // Shots are of the settled state: an entry animation caught half way reads as a washed-out panel.
    await page.emulateMedia({ colorScheme: SCHEME, reducedMotion: "reduce" });
  }
  // 系统的选文件夹对话框 Playwright 点不到：在主进程里换成直接返回测试项目
  await app.evaluate(({ dialog }, dir) => {
    dialog.showOpenDialog = (async () => ({
      canceled: false,
      filePaths: [dir],
    })) as unknown as typeof dialog.showOpenDialog;
  }, project);
  return { app, page };
}

const shot = (page: Page, name: string) =>
  SHOTS ? page.screenshot({ path: join(SHOTS, `${name}-${SCHEME}.png`) }) : Promise.resolve(undefined);
const pane = (page: Page) => page.getByRole("region", { name: "和 NextEDA 团队对话" });
const log = (page: Page) => pane(page).getByRole("log");
/** 决定卡固定在输入框上方，不在对话记录里 */
const asks = (page: Page) => pane(page).locator("[data-decision]");
/** 项目菜单（原来的项目条和看板上的工程状态、插件）：点顶栏的项目名打开 */
const projectMenu = (page: Page) => page.getByRole("region", { name: "项目", exact: true });
const projectButton = (page: Page) => page.getByRole("banner").getByRole("button", { name: /已信任|只读/ });
async function openProjectMenu(page: Page) {
  if (!(await projectMenu(page).isVisible())) await projectButton(page).click();
  await expect(projectMenu(page)).toBeVisible();
  return projectMenu(page);
}
/** 在项目菜单里点一个动作 */
async function projectAction(page: Page, name: string) {
  const menu = await openProjectMenu(page);
  await menu.getByRole("button", { name, exact: true }).click();
}
async function trustProject(app: ElectronApplication, page: Page) {
  await projectAction(page, "信任此项目");
  await andWaitForRestart(app, page, () =>
    page.getByRole("dialog").getByRole("button", { name: "信任" }).click(),
  );
}
const stage = (page: Page) => page.getByRole("region", { name: "图和检查结果" });
const checks = (page: Page) => stage(page).getByRole("tabpanel", { name: "检查" });
const plugins = (page: Page) => projectMenu(page).getByRole("region", { name: "插件" });
const results = (page: Page) => page.getByRole("region", { name: "项目操作结果" });
const titleStatus = (page: Page) => page.getByRole("banner").getByRole("status");
const workerPid = (app: ElectronApplication) =>
  app.evaluate(({ app: a }) => a.getAppMetrics().find((m) => m.name === "NextEDA Agent Worker")?.pid);

/** 页面收到的 Worker 状态，从这次调用起记 */
type PhaseLog = { __phases?: string[]; __unwatch?: () => void };
const watchPhases = (page: Page) =>
  page.evaluate(() => {
    const w = globalThis as unknown as PhaseLog & {
      nexteda: { agent: { onState(l: (s: { phase: string }) => void): () => void } };
    };
    w.__unwatch?.();
    const phases: string[] = [];
    w.__phases = phases;
    w.__unwatch = w.nexteda.agent.onState((s) => phases.push(s.phase));
  });
const sawRestart = (page: Page) =>
  page.evaluate(() => {
    const phases = (globalThis as unknown as PhaseLog).__phases ?? [];
    return phases.includes("starting") && phases.at(-1) === "ready";
  });

/**
 * 点了会换 Worker 的操作：等 pid 换了，再等页面自己收到「正在启动 → 就绪」。
 * 只看主进程的 pid 不够：页面可能还没收到「正在启动」，状态栏上还是旧进程的「助手就绪」，这时发的话落到要被杀的旧进程上
 *（Windows 上常碰上，#274 起这条用例时好时坏）。
 */
async function andWaitForRestart(app: ElectronApplication, page: Page, action: () => Promise<void>) {
  const before = await workerPid(app);
  await watchPhases(page);
  await action();
  await expect.poll(() => workerPid(app)).not.toBe(before);
  await expect.poll(() => sawRestart(page)).toBe(true);
  // 进程起来了：有密钥写「助手就绪」，没密钥写「还不能回答」（两种都说明新进程已经能收话，只是后者回答不了）
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText(
    /^(助手就绪|还不能回答：没填密钥)$/,
  );
}

const resultCount = async (page: Page) =>
  (((await log(page).textContent()) ?? "").match(/工具结果：/g) ?? []).length;

/** 对话里点得开的一行：收起来的一串步骤，或其中一步 */
const stepLine = (page: Page, text: string | RegExp) =>
  log(page).locator("summary").filter({ hasText: text });

/** 发一句工具脚本并等这一轮收尾（网关在工具结果回来后念一遍「工具结果：…」），不会被前面几轮的同样文字骗过 */
async function tool(page: Page, text: string) {
  // 上一轮还在收尾时发不出去（输入框要等就绪），先等它结束
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  const before = await resultCount(page);
  await say(page, text);
  await expect.poll(() => resultCount(page)).toBeGreaterThan(before);
}

async function say(page: Page, text: string) {
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  await field.fill(text);
  // 发送钮只在「助手就绪、没有一轮在跑、框里有字」时可点：先等它可点，回车才不会被吞；
  // 回车后框要清空（话被收走了），没清空就是没发出去，在这里失败比在后面等结果超时更容易看出原因
  await expect(page.getByRole("button", { name: "发送" })).toBeEnabled();
  await field.press("Enter");
  await expect(field).toHaveValue("");
}

test("打开项目：默认只读，宿主以只读连上；写工具被拦；信任后宿主可写，转正要你在决策卡上同意", async () => {
  const { app, page } = await launch();
  await expect(titleStatus(page)).toContainText("还没有打开项目");
  await shot(page, "project-none");

  // 打开项目文件夹：默认只读，Worker 换新进程并连上宿主。换进程那几秒宿主状态不知道，
  // 顶栏和看板不能闪「没有找到读取工程的程序」（那是让人重装的错误）
  await page.evaluate(() => {
    // e2e 按 Node 类型检查，没有 DOM 类型：用到的几样自己写出来
    type Text = { textContent: string | null };
    const g = globalThis as unknown as {
      document: { body: Text };
      MutationObserver: new (cb: () => void) => { observe(node: Text, options: object): void };
      __falseMissing: string[];
    };
    g.__falseMissing = [];
    new g.MutationObserver(() => {
      const text = g.document.body.textContent ?? "";
      if (text.includes("没有找到读取工程的程序")) g.__falseMissing.push(text);
    }).observe(g.document.body, { subtree: true, childList: true, characterData: true });
  });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await expect(projectButton(page)).toContainText("只读");
  await expect(titleStatus(page)).toContainText("项目已连接");
  expect(
    await page.evaluate(() => (globalThis as unknown as { __falseMissing: string[] }).__falseMissing),
  ).toEqual([]);
  await shot(page, "project-readonly");

  // 只读：读类工具能用，写类工具被拦
  await tool(page, "工具 workspace_status {}");
  await expect(log(page)).toContainText('"mode":"readonly"'); // 宿主本身是以只读模式启动的，不只是运行时拦着

  // 工具调用是一句话，原文折叠着，点开才看
  const call = log(page).locator("details").first();
  await expect(call).toContainText("查看工程状态");
  await expect(call).toContainText(/\d+ 个文件/);
  await expect(call.locator("pre").first()).toBeHidden();
  await call.locator("summary").click();
  await expect(call.locator("pre").first()).toBeVisible();
  await expect(call).toContainText('"approvalEpoch"');
  await shot(page, "chat-tool-call");
  // 键盘：焦点在摘要上，回车收起、空格再展开（disclosure 模式）
  await call.locator("summary").press("Enter");
  await expect(call.locator("pre").first()).toBeHidden();
  await call.locator("summary").press("Space");
  await expect(call.locator("pre").first()).toBeVisible();
  await tool(page, `工具 workspace_create_workcopy {"runId":"r0","scope":"hardware/board1"}`);
  await expect(log(page)).toContainText("做一份副本，改动先在副本里做（hardware/board1）");
  await expect(log(page)).toContainText("已拦截：");

  // 信任：先看懂后果
  await projectAction(page, "信任此项目");
  const confirm = page.getByRole("dialog");
  await expect(confirm).toContainText("改动或删除工程文件、下单付款，助手会先问你");
  await shot(page, "project-trust");
  await andWaitForRestart(app, page, () => confirm.getByRole("button", { name: "信任" }).click());
  await expect(projectButton(page)).toContainText("已信任");
  await expect(titleStatus(page)).toContainText("项目已连接");

  // 建副本、改副本，再转正：宿主经 elicitation 问人，界面出一张决策卡（只有这一张，运行时不再弹第二张）
  await tool(page, `工具 workspace_create_workcopy {"runId":"r1","scope":"hardware/board1"}`);
  writeFileSync(join(project, ".nexteda", "workcopy", "r1", "hardware", "board1", "board.txt"), "rev3\n");

  await say(page, `工具 workspace_promote_workcopy {"runId":"r1","expectedEpoch":1}`);
  const card = pane(page).getByRole("region", { name: /写进你的工程/ });
  await expect(card).toBeVisible();
  await expect(card).toContainText("board.txt");
  await expect(asks(page)).toHaveCount(1);
  expect(readFileSync(join(project, "hardware", "board1", "board.txt"), "utf8")).toBe("rev1\n"); // 还没同意，没写
  await shot(page, "decision-card");

  // 页面重载：没回答的卡在 Worker 那边还开着，重连后重新出现，照样能回答
  await page.reload();
  const again = pane(page).getByRole("region", { name: /写进你的工程/ });
  await expect(again).toBeVisible();
  await expect(again).toContainText("board.txt");
  await again.getByRole("button", { name: /^同意/ }).click();
  await expect(log(page)).toContainText("你同意了");
  await expect
    .poll(() => readFileSync(join(project, "hardware", "board1", "board.txt"), "utf8"))
    .toBe("rev3\n");
  await shot(page, "decision-approved");
  await app.close();
});

test("在决策卡上拒绝：不写，助手拿到被拒绝的结果", async () => {
  const { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);

  await tool(page, `工具 workspace_create_workcopy {"runId":"r2","scope":"hardware/board1"}`);
  writeFileSync(join(project, ".nexteda", "workcopy", "r2", "hardware", "board1", "board.txt"), "rev9\n");
  await say(page, `工具 workspace_promote_workcopy {"runId":"r2","expectedEpoch":1}`);
  const card = pane(page).getByRole("region", { name: /写进你的工程/ });
  await card.getByRole("button", { name: "不同意" }).click();
  await expect(log(page)).toContainText("你拒绝了，没有执行");
  expect(readFileSync(join(project, "hardware", "board1", "board.txt"), "utf8")).toBe("rev1\n");

  // 运行时自己的副作用审批走同一张卡：联网命令要你同意，拒绝了就不执行
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  await say(page, `工具 exec_project_command {"command":"curl http://127.0.0.1:1/x"}`);
  const network = pane(page).getByRole("region", { name: /把内容发到外部/ });
  await expect(network).toBeVisible();
  await expect(network).toContainText("curl http://127.0.0.1:1/x");
  await network.getByRole("button", { name: "不同意" }).click();
  await expect(log(page)).toContainText("你拒绝了，没有执行：把内容发到外部");
  await expect(stopButton(page)).toHaveCount(0);

  // 刷新后卡不在了，两步仍说是你没同意，不说成失败
  await page.reload();
  await expect(log(page).locator("summary").filter({ hasText: "你没有同意，没有执行" })).toHaveCount(2);
  await expect(log(page)).not.toContainText("失败：");
  await app.close();
});

test("批量脚本：线程在打包产物里起得来；里面每一步单独列出，只读照样拦、要确认的照样弹卡", async () => {
  const { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  const run = (purpose: string, code: string) => `工具 run_tool_script ${JSON.stringify({ purpose, code })}`;

  await tool(
    page,
    run(
      "读板子文件",
      `const file = await tools.call('workspace_read_file', { path: 'hardware/board1/board.txt' });
       try { await tools.call('workspace_create_workcopy', { runId: 's0', scope: 'hardware/board1' }) }
       catch (e) { console.log('写被拦下') }
       return JSON.stringify(file).includes('rev1')`,
    ),
  );
  await stepLine(page, /做了 3 步|共 3 步/).click();
  await expect(stepLine(page, "读取文件：hardware/board1/board.txt")).toBeVisible();
  await expect(stepLine(page, "已拦截：")).toBeVisible();
  await stepLine(page, "跑一段脚本：读板子文件").click();
  // 前一个是参数，里面有脚本原文；后一个是结果
  const result = log(page).locator("pre").filter({ hasText: "写被拦下" }).last();
  await expect(result).toContainText("true");
  await shot(page, "script-readonly");

  await trustProject(app, page);
  await tool(
    page,
    run(
      "做副本",
      `await tools.call('workspace_create_workcopy', { runId: 's1', scope: 'hardware/board1' }); return 'ok'`,
    ),
  );
  writeFileSync(join(project, ".nexteda", "workcopy", "s1", "hardware", "board1", "board.txt"), "rev7\n");
  await say(
    page,
    run(
      "写进工程",
      `try { await tools.call('workspace_promote_workcopy', { runId: 's1', expectedEpoch: 1 }); return '写了' }
       catch (e) { return '没写成' }`,
    ),
  );
  // 同意跑脚本这件事不存在：里面要确认的那一步自己弹卡
  const card = pane(page).getByRole("region", { name: /写进你的工程/ });
  await expect(card).toBeVisible();
  await expect(asks(page)).toHaveCount(1);
  await shot(page, "script-card");
  await card.getByRole("button", { name: "不同意" }).click();
  await expect(log(page)).toContainText("没写成");
  expect(readFileSync(join(project, "hardware", "board1", "board.txt"), "utf8")).toBe("rev1\n");
  await shot(page, "script-refused");
  await app.close();
});

test("项目菜单和检查页：宿主连上后显示真实状态、证据和插件；助手改动后立刻刷新（推送）", async () => {
  // 把核对间隔调得很长：这一段里的更新只能来自宿主的推送
  const { app, page } = await launch({ NEXTEDA_BOARD_POLL_MS: "600000" });
  // 没开项目：没有项目菜单，也没有右边那一块
  await expect(projectButton(page)).toHaveCount(0);
  await expect(stage(page)).toHaveCount(0);
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  const menu = await openProjectMenu(page);
  const status = menu.getByRole("region", { name: "工程状态" });
  await expect(status).toContainText("只读");
  await expect(status).toContainText("文件");
  await expect(status).toContainText("project.md");
  await expect(plugins(page)).toContainText("嘉立创");
  await expect(stage(page)).toHaveCount(0); // 还没有图、没有结论
  await shot(page, "menu-readonly");
  await page.keyboard.press("Escape");
  await expect(projectMenu(page)).toBeHidden();

  await trustProject(app, page);

  // 助手记一条证据：宿主在提交后推送，右边立刻出现检查页（核对间隔是 10 分钟，只能是推送）
  await tool(
    page,
    `工具 workspace_record_evidence {"subject":"上拉电阻核对","verdict":"fail","source":"tool","reference":"calc-1","files":["hardware/board1/board.txt"]}`,
  );
  await expect(checks(page)).toContainText("上拉电阻核对", { timeout: 5000 });
  await expect(checks(page)).toContainText("检查程序跑出来的");
  await expect(checks(page)).not.toContainText("已失效");
  await shot(page, "checks-evidence");

  // 页用方向键能换，到头绕回来，插件的页也在里面；没有数据的页照实说
  await stage(page).getByRole("tab", { name: "检查" }).press("End");
  await expect(stage(page).getByRole("tab", { name: "3D" })).toBeFocused();
  await stage(page).getByRole("tab", { name: "3D" }).press("ArrowRight");
  await expect(stage(page).getByRole("tab", { name: "原理图" })).toBeFocused();
  await expect(stage(page).getByRole("tabpanel")).toContainText("还没有原理图");
  await stage(page).getByRole("tab", { name: "PCB" }).click();
  await expect(stage(page).getByRole("tabpanel")).toContainText("还没有 PCB 图");
  await stage(page).getByRole("tab", { name: "物料" }).click();
  await expect(stage(page).getByRole("tabpanel")).toContainText("还没有物料表");

  // 页面重载：新接上的端口先收到最近一份（核对间隔是 10 分钟，等不到下一次推送）
  await page.reload();
  await expect(checks(page)).toContainText("上拉电阻核对", { timeout: 5000 });
  await app.close();
});

test("检查页：用户手改了证据绑定的文件，核对后标黄失效", async () => {
  const { app, page } = await launch({ NEXTEDA_BOARD_POLL_MS: "500" });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await tool(
    page,
    `工具 workspace_record_evidence {"subject":"上拉电阻核对","verdict":"fail","source":"inference","reference":"calc-1","files":["hardware/board1/board.txt"]}`,
  );
  await expect(checks(page)).toContainText("上拉电阻核对");
  await expect(checks(page)).not.toContainText("已失效");

  // 用户在别的软件里手改了文件：宿主不会推送，靠核对发现
  writeFileSync(join(project, "hardware", "board1", "board.txt"), "rev2 改过了\n");
  await expect(checks(page)).toContainText("已失效：改了 hardware/board1/board.txt");
  await expect(stage(page)).toContainText("1 条检查记录 · 1 条已失效");
  await shot(page, "checks-stale");

  // 需求写进 project.md 就列出来；新结论代替旧的，旧的收起来；依据点开才看
  writeFileSync(
    join(project, "project.md"),
    "# 测试板\n\n## 需求\n\n- [R-1] I2C 上拉合适。\n- [R-2] 能过 EMC。\n",
  );
  await expect(checks(page)).toContainText("2 条还没查清");
  await tool(
    page,
    `工具 workspace_record_evidence {"subject":"上拉电阻核对","verdict":"fail","source":"inference","reference":"calc-2","files":["hardware/board1/board.txt"],"dependsOn":["req:R-1"]}`,
  );
  await expect(checks(page)).toContainText("1 条不满足，1 条还没查清");
  await expect(checks(page)).not.toContainText("calc-1");
  await expect(stage(page)).toContainText("1 条检查记录 · 需求 1 条不满足，1 条还没查清");
  await checks(page).getByRole("button", { name: "第 2 条的依据" }).click();
  await expect(checks(page)).toContainText("关系到：需求 R-1");
  await checks(page).getByRole("button", { name: "看已经代替或作废的 1 条" }).click();
  await expect(checks(page)).toContainText("第 2 条是后来重做的同一项检查");
  await shot(page, "checks-requirements");

  // 需求改了，结论就过期；点「重做」是给助手发一句话
  writeFileSync(join(project, "project.md"), "# 测试板\n\n## 需求\n\n- [R-1] 上拉改成 2.2k。\n");
  await expect(checks(page)).toContainText("已失效：需求 R-1 改了");
  await checks(page).getByRole("button", { name: "重做过期的检查" }).click();
  await expect(log(page)).toContainText("把过期的检查重做一遍");

  // 关掉项目重开应用：首页上打了一半的话，点开这个有检查记录的项目、离开首页以后还在
  await projectAction(page, "关闭这个项目（文件保留）");
  // 等真的关上再退出：点完就退，主进程可能还没记下
  await expect(page.getByRole("banner")).toContainText("还没有打开项目");
  await app.close();
  const again = await launch();
  const field = again.page.getByRole("textbox", { name: "给 NextEDA 的话" });
  await field.fill("话打到一半");
  await again.page
    .getByRole("region", { name: "我的板子" })
    .getByRole("listitem")
    .getByRole("button")
    .click();
  await expect(stage(again.page)).toBeVisible();
  await expect(again.page.getByRole("heading", { name: "接着做，还是开一块新的？" })).toHaveCount(0);
  await expect(field).toHaveValue("话打到一半");
  await again.app.close();
});

test("宿主等人的时间到了撤回问题：决策卡自己标失效，没写", async () => {
  const { app, page } = await launch({ NEXTEDA_HOST_REVIEW_TIMEOUT_SECS: "2" });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await tool(page, `工具 workspace_create_workcopy {"runId":"r3","scope":"hardware/board1"}`);
  writeFileSync(join(project, ".nexteda", "workcopy", "r3", "hardware", "board1", "board.txt"), "rev5\n");
  await say(page, `工具 workspace_promote_workcopy {"runId":"r3","expectedEpoch":1}`);
  await expect(pane(page).getByRole("region", { name: /写进你的工程/ })).toBeVisible();
  // 不点任何按钮，等宿主放弃
  await expect(log(page)).toContainText("已失效，没有执行：把改动写进你的工程");
  await expect(asks(page)).toHaveCount(0);
  expect(readFileSync(join(project, "hardware", "board1", "board.txt"), "utf8")).toBe("rev1\n");
  await app.close();
});

test("技能包目录进了系统提示词前缀，主程真读了一份包文件，会话记录里查得到", async () => {
  const { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page); // 信任后会话才落盘
  await tool(
    page,
    `工具 pack_read {"pluginId":"nexteda.pack-mcu-hardware-skills","path":"skills/03-i2c-and-sensors.md"}`,
  );
  await say(page, "再说一句");
  await expect(log(page)).toContainText("收到：再说一句");

  const systems = gateway.requests.map((r) => JSON.stringify(r.body.system));
  expect(systems.length).toBeGreaterThanOrEqual(3);
  expect(systems[0]).toContain("Hardware knowledge packs");
  expect(systems[0]).toContain("nexteda.pack-mcu-hardware-skills");
  expect(systems[0]).toContain("skills/03-i2c-and-sensors.md");
  expect(systems[0]).toContain("pitfalls/mcu-antipatterns.json");
  // 目录只有路径和一句话，不含包文件正文；每个请求的系统提示逐字节相同（不破坏提示缓存）
  expect(systems[0]).not.toContain("SHT40-AD1B");
  expect(new Set(systems).size).toBe(1);

  const session = readFileSync(join(project, ".nexteda", "sessions", "desktop.jsonl"), "utf8");
  const records = session
    .trim()
    .split("\n")
    .map(
      (l) =>
        JSON.parse(l) as { message?: { blocks: { type: string; name?: string; arguments?: unknown }[] } },
    );
  const calls = records
    .flatMap((r) => r.message?.blocks ?? [])
    .filter((b) => b.type === "tool_call" && b.name === "pack_read");
  expect(calls).toHaveLength(1);
  expect(JSON.stringify(calls[0]?.arguments)).toContain("03-i2c-and-sensors.md");
  expect(session).toContain("SHT40"); // 工具结果是宿主校验过的包文件原文
  await app.close();
});

/** 把一个插件写进宿主直接运行的那个文件夹（`--plugins`）：文件照抄 */
function writePlugin(dir: string, files: Record<string, string>, manifest: Record<string, unknown>) {
  mkdirSync(dir, { recursive: true });
  const names = Object.keys(files).sort();
  for (const name of names) writeFileSync(join(dir, name), files[name] ?? "");
  writeFileSync(
    join(dir, "nexteda-plugin.json"),
    JSON.stringify({
      schemaVersion: 1,
      version: "0.0.0",
      description: "测试用",
      kind: "process",
      license: "Apache-2.0",
      files: names,
      signature: { publisher: "test", status: "unsigned" },
      ...manifest,
    }),
  );
}

/**
 * 让宿主用本机 Node 起插件的启动脚本。宿主只在自己所在目录找 node，开发用 NEXTEDA_NODE / NEXTEDA_ALLOW_NODE_NETWORK
 * 两个开关；Worker 起宿主时不带这些环境变量，所以包一层把它们设上再起真宿主。官方市场也关掉，测试不去真网站。
 */
function hostWithNode(root: string): string {
  const win = process.platform === "win32";
  const hostBin = join(root, win ? "host.cmd" : "host.sh");
  writeFileSync(
    hostBin,
    win
      ? `@echo off\r\nset NEXTEDA_NODE=${process.execPath}\r\nset NEXTEDA_ALLOW_NODE_NETWORK=1\r\nset NEXTEDA_OFFICIAL_MARKET= \r\n"${HOST_BIN}" %*\r\n`
      : `#!/bin/sh\nexport NEXTEDA_NODE='${process.execPath}' NEXTEDA_ALLOW_NODE_NETWORK=1 NEXTEDA_OFFICIAL_MARKET=' '\nexec '${HOST_BIN}' "$@"\n`,
  );
  chmodSync(hostBin, 0o755);
  return hostBin;
}

const fixture = (...path: string[]) => readFileSync(join(__dirname, "fixtures", ...path), "utf8");

/** 假的嘉立创插件（`nexteda.eda-jlceda`）：改图，说改了什么，带渲染图 */
function fakeEda(root: string): { pluginsDir: string; hostBin: string } {
  const pluginsDir = join(root, "plugins");
  writePlugin(
    join(pluginsDir, "nexteda.eda-jlceda"),
    { "fake-eda.mjs": fixture("fake-eda", "fake-eda.mjs") },
    {
      id: "nexteda.eda-jlceda",
      name: "假嘉立创（e2e）",
      entry: "fake-eda.mjs",
      permissions: {
        filesystem: "workcopy-only",
        output: "run-dir",
        network: "none",
        externalBinary: ["node"],
      },
    },
  );
  return { pluginsDir, hostBin: hostWithNode(root) };
}

/** 一个会做 3D 模型、自己也带一页的插件，和随程序带的 3D 预览 */
async function openPagesProject() {
  const pluginsDir = join(userData, "plugins");
  writePlugin(
    join(pluginsDir, "test.maker"),
    { "maker.mjs": fixture("pages", "maker.mjs"), "page.html": fixture("pages", "page.html") },
    {
      id: "test.maker",
      name: "做模型的（e2e）",
      entry: "maker.mjs",
      views: [{ id: "try", title: "试探", file: "page.html" }],
      permissions: { filesystem: "none", output: "run-dir", network: "none", externalBinary: ["node"] },
    },
  );
  cpSync(join(PLUGINS, "view-3d"), join(pluginsDir, "view-3d"), { recursive: true });
  const env = { NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_HOST_BIN: hostWithNode(userData) };
  const { app, page } = await launch(env);
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await say(page, `工具 plugins_verify_tool_pins {"pluginId":"test.maker"}`);
  await asks(page).first().getByRole("button", { name: /^同意/ }).click();
  await expect(log(page)).toContainText("你同意了");
  await tool(page, "工具 test_maker__make_model {}");
  return { app, page };
}
/** 页面自己的框：没有别的框 */
const inside = (page: Page, title: string) => stage(page).frameLocator(`iframe[title="${title}"]`);

test("插件的页面：别的插件做出 3D 模型，3D 页就翻出来并画好；停在那一页，翻走再回来不重画", async () => {
  const { app, page } = await openPagesProject();
  const tab = stage(page).getByRole("tab", { name: "3D" });
  await expect(tab).toHaveAttribute("aria-selected", "true");
  const panel = stage(page).getByRole("tabpanel", { name: "3D" });
  await expect(panel).toContainText("这一页由插件「3D 预览」画");
  const view = inside(page, "3D");
  await expect(view.getByRole("button", { name: "适应" })).toBeVisible();
  // 板子是绿的：说明模型和它的颜色都读到、画出来了
  const green = async () => {
    const { data } = decodePng(await view.locator("canvas").screenshot());
    let count = 0;
    for (let i = 0; i < data.length; i += 4)
      if ((data[i + 1] ?? 0) > (data[i] ?? 0) + 20 && (data[i + 1] ?? 0) > (data[i + 2] ?? 0) + 10) count++;
    return count;
  };
  await expect.poll(green).toBeGreaterThan(10_000);
  await view.getByRole("button", { name: "底面" }).click();
  await stage(page).getByRole("tab", { name: "检查" }).click();
  await expect(panel).toBeHidden();
  await tab.click();
  await expect(view.getByRole("button", { name: "底面" })).toHaveAttribute("aria-pressed", "true");
  await shot(page, "plugin-page");
  await app.close();
});

test("插件的页面：联不上网、碰不到窗口、跳不走，只能用自己的只读工具，也只能读交给它的文件", async () => {
  // 谁来连都算漏：网页请求、连接都记下
  let reached = 0;
  const outside = createServer((socket) => {
    reached += 1;
    socket.destroy();
  });
  await new Promise<void>((ready) => outside.listen(0, "127.0.0.1", ready));
  const port = (outside.address() as AddressInfo).port;
  const outsideUdp = createSocket("udp4", () => {
    reached += 1;
  });
  await new Promise<void>((ready) => outsideUdp.bind(port, "127.0.0.1", ready));
  const { app, page } = await openPagesProject();
  const menu = await openProjectMenu(page);
  await menu.getByRole("button", { name: "打开「试探」" }).click();
  await expect(stage(page).getByRole("tabpanel", { name: "试探" })).toContainText(
    "由插件「做模型的（e2e）」画",
  );
  await expect(inside(page, "试探").getByRole("heading")).toHaveText("确认写进工程");
  const rogue = (
    await Promise.all(page.frames().map(async (f) => ((await f.title()) === "试探" ? f : null)))
  ).find((f) => f !== null) as Frame;

  type Asking = { ask(method: string, params: object): Promise<{ content: unknown[] }> };
  const ask = (method: string, params: object) =>
    rogue.evaluate(([m, p]) => (globalThis as unknown as Asking).ask(m, p), [method, params] as const);
  // 自己的只读工具能用；会改东西的、别人的、宿主的都不行
  const looked = await ask("tools/call", { name: "look", arguments: { what: "R1" } });
  expect(looked.content[0]).toEqual({ type: "text", text: "看到了 R1" });
  expect(await ask("tools/call", { name: "change", arguments: {} })).toContain("只读");
  for (const name of ["workspace_status", "plugins_list", "test_maker__look", "../look"])
    expect(await ask("tools/call", { name, arguments: {} }), name).not.toHaveProperty("content");
  // 3D 页拿到了模型，这一页没有：它报得出地址也读不了
  const [run] = readdirSync(join(project, ".nexteda", "runs", "test_maker"));
  const uri = `nexteda://run/test_maker/${run}/board.obj`;
  expect(await ask("resources/read", { uri })).toContain("交给");
  expect(await ask("resources/read", { uri: "nexteda://workspace/state" })).toContain("交给");
  expect(await ask("ui/message", { role: "user", content: [] })).toContain("不支持");

  // 出不去：先试请求和连接，再试跳走
  const tried = await rogue.evaluate(async (to) => {
    // biome-ignore lint/suspicious/noExplicitAny: 在页面里跑的
    const g = globalThis as any;
    const said = async (act: () => unknown) => {
      try {
        await act();
        return "成了";
      } catch (err) {
        return `没成：${err}`;
      }
    };
    const head = g.document.head;
    const add = (tag: string, props: object) =>
      head.append(Object.assign(g.document.createElement(tag), props));
    const http = `http://127.0.0.1:${to}/`;
    const results = {
      fetch: await said(() => g.fetch(http)),
      storage: await said(() => g.localStorage.length),
      parent: await said(() => g.parent.document.title),
      top: await said(() => {
        g.top.location.href = http;
      }),
      popup: g.open(http) === null,
    };
    add("img", { src: `${http}img` });
    add("script", { src: `${http}script` });
    for (const rel of ["prefetch", "preconnect", "stylesheet", "modulepreload"])
      add("link", { rel, href: http });
    await said(() => new g.WebSocket(`ws://127.0.0.1:${to}`));
    await said(() => g.navigator.sendBeacon(http, "x"));
    await said(async () => {
      const address = `127.0.0.1:${to}`;
      const urls = [`turn:${address}?transport=tcp`, `turn:${address}`, `stun:${address}`];
      const peer = new g.RTCPeerConnection({ iceServers: [{ urls, username: "u", credential: "c" }] });
      peer.createDataChannel("x");
      await peer.setLocalDescription(await peer.createOffer());
    });
    await new Promise((done) => g.setTimeout(done, 2000));
    return results;
  }, port);
  expect(tried).toMatchObject({ popup: true });
  for (const what of ["fetch", "storage", "parent"] as const) expect(tried[what], what).toContain("没成");
  await rogue.evaluate((to) => {
    // biome-ignore lint/suspicious/noExplicitAny: 在页面里跑的
    (globalThis as any).location.href = `http://127.0.0.1:${to}/leak?what=R1`;
  }, port);
  await page.waitForTimeout(1000);
  expect(reached).toBe(0);
  await app.close();
  outside.close();
  outsideUdp.close();
});

test("转正决策卡：改了什么由做改动的插件说，改前改后的渲染图并排；没人说过就照实说没有说明", async () => {
  const { pluginsDir, hostBin } = fakeEda(userData);
  const { app, page } = await launch({ NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_HOST_BIN: hostBin });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await tool(page, `工具 workspace_create_workcopy {"runId":"r1","scope":"hardware/board1"}`);
  await tool(page, `工具 workspace_create_workcopy {"runId":"r2","scope":"hardware/board1"}`);

  // 假插件的工具要先钉住：宿主把它读到的工具描述给人看，人同意才放行
  await say(page, `工具 plugins_verify_tool_pins {"pluginId":"nexteda.eda-jlceda"}`);
  const pin = asks(page).first();
  await expect(pin).toBeVisible();
  await pin.getByRole("button", { name: /^同意/ }).click();
  await expect(log(page)).toContainText("你同意了");

  // 改图：r1 经过假插件的 apply（前后两张图在宿主的运行目录里）
  const manifest = join(project, ".nexteda", "workcopy", "r1", "hardware", "board1", "board.txt");
  await tool(
    page,
    `工具 nexteda_eda_jlceda__jlceda_apply_changes ${JSON.stringify({ workcopyManifest: manifest, render: true, changes: [] })}`,
  );
  await expect(log(page)).toContainText('"status":"verified"');

  await page.setViewportSize({ width: 1024, height: 768 }); // 小窗口也要成立
  await say(page, `工具 workspace_promote_workcopy {"runId":"r1","expectedEpoch":1}`);
  const card = pane(page).getByRole("region", { name: /写进你的工程/ });
  await expect(card).toBeVisible();
  // 带图的卡一到，右边出现改前改后；默认看改后，说清楚还没写
  const sheet = stage(page).getByRole("tabpanel", { name: "原理图" });
  await expect(sheet.getByRole("group", { name: /原理图（改后）/ })).toBeVisible();
  await expect(shown(sheet, "svg")).toContainText("M0_LINK");
  await expect(sheet).toContainText("还没写进工程");
  await sheet.getByRole("button", { name: "改前" }).click();
  await expect(sheet.getByRole("group", { name: /原理图（改前）/ })).toBeVisible();
  await expect(shown(sheet, "svg")).not.toContainText("M0_LINK");
  await sheet.getByRole("button", { name: "改后" }).click();
  await expect(card).toContainText("board.txt"); // 宿主按真实文件算的清单还在
  await expect(card.getByRole("heading", { name: /改了什么/ })).toBeVisible();
  await expect(card).toContainText("新增器件：R1");
  await expect(card).toContainText("改了器件 U1：料号 C100 → C200");
  await expect(card).toContainText("假嘉立创（e2e） 说的");
  await expect(card).toContainText("新增原理图网络：M0_LINK");
  await expect(card).toContainText("原理图网络 GND：接上 R1.2");
  await expect(card).not.toContainText("没有说明");
  // 改前改后已经在右边（上面切换看过，两张内容不同），卡里不再放缩略图
  await expect(card.locator("img")).toHaveCount(0);
  await expect(card.getByRole("heading", { level: 2 })).toHaveText("把改动写进你的工程？");
  // 在等人：对话里写「等你决定」，不写「正在处理」、不转圈
  await expect(log(page)).toContainText("等你决定");
  await expect(log(page).getByRole("status")).toHaveCount(0);
  await shot(page, "decision-diff");
  // 小窗口里卡内只能上下滚：没有任何东西比卡宽
  const horizontalOverflow = () =>
    card.evaluate((el) => {
      const scroll = el.firstElementChild as unknown as { scrollWidth: number; clientWidth: number };
      return scroll.scrollWidth - scroll.clientWidth;
    });
  expect(await horizontalOverflow()).toBe(0);

  // 先说人话：标题是要做什么，没有内部动作名；宿主原文收在「技术细节」里，一个字没改
  await expect(card).toHaveAccessibleName("把改动写进你的工程");
  await expect(card.locator("h2")).not.toContainText("workspace_promote_workcopy");
  const technical = card.locator("details");
  await expect(technical).not.toHaveAttribute("open", "");
  const raw = card.locator("pre");
  await technical.locator("summary").click();
  await expect(raw).toContainText("hardware/board1/board.txt");
  await expect(raw).toContainText("sha256");
  await expect(raw).toContainText("approvalEpoch");
  await expect(technical).toContainText("你同意的就是这份原文");
  expect(await horizontalOverflow()).toBe(0);

  // 小窗口（1024×768，上面已设）里卡比对话栏高：正文在卡内滚动，「拒绝」「同意」始终在窗口里；焦点不在「同意」上
  const approve = card.getByRole("button", { name: /^同意/ });
  const decline = card.getByRole("button", { name: "不同意" });
  for (const button of [approve, decline]) {
    await expect(button).toBeVisible();
    const box = await button.boundingBox();
    expect((box?.y ?? 0) + (box?.height ?? 0)).toBeLessThanOrEqual(768);
    expect(box?.y ?? 0).toBeGreaterThan(0);
  }
  expect(
    await page.evaluate(
      () =>
        (globalThis as unknown as { document: { activeElement: { textContent: string | null } | null } })
          .document.activeElement?.textContent,
    ),
  ).not.toBe("同意");
  await shot(page, "decision-small-window");
  // 对话翻到最上面，卡和按钮还在原处
  await log(page).evaluate((el) => {
    (el.parentElement as unknown as { scrollTop: number }).scrollTop = 0;
  });
  await expect(approve).toBeInViewport();
  await expect(decline).toBeInViewport();
  await card.getByRole("button", { name: "不同意" }).click();
  await expect(log(page)).toContainText("你拒绝了，没有执行");
  // 按钮跟着卡消失了：焦点回到输入框
  await expect(page.getByLabel("给 NextEDA 的话")).toBeFocused();
  // 拒绝后工程没改：右边回到改前
  await expect(sheet.getByRole("group", { name: /原理图（改前）/ })).toBeVisible();
  await expect(sheet).toContainText("工程没有改");

  // r2 是直接改的文件，没有插件说过：卡上照实说，不留空白
  // 拒绝后上一轮还要收尾（助手念一遍被拒绝的结果）：等它结束再发下一句，发早了会被丢
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  writeFileSync(join(project, ".nexteda", "workcopy", "r2", "hardware", "board1", "board.txt"), "rev5\n");
  await say(page, `工具 workspace_promote_workcopy {"runId":"r2","expectedEpoch":1}`);
  const plain = pane(page).getByRole("region", { name: /写进你的工程/ });
  await expect(plain).toBeVisible();
  await expect(plain).toContainText("有 1 个文件的改动没有说明：hardware/board1/board.txt");
  await expect(plain.locator("img")).toHaveCount(0);
  await shot(page, "decision-diff-none");
  await plain.getByRole("button", { name: "不同意" }).click();
  await app.close();
});

/** 走到「一张带改前改后图的决定卡在等人」：返回时右边已经是画布。`say` 先说一句话，留下一条能认位号的回答 */
async function figurePending(sheets: { before: string; after: string }, talk?: string) {
  const { pluginsDir, hostBin } = fakeEda(userData);
  for (const [side, svg] of Object.entries(sheets)) {
    writeFileSync(join(pluginsDir, "nexteda.eda-jlceda", `${side}.svg`), svg);
  }
  const { app, page } = await launch({ NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_HOST_BIN: hostBin });
  // 记下界面上的策略违规和发往外面的请求
  await page.evaluate(() => {
    const w = globalThis as unknown as {
      __csp: string[];
      __long: number[];
      document: EventTarget;
      PerformanceObserver: new (
        cb: (list: { getEntries(): { duration: number }[] }) => void,
      ) => {
        observe(options: object): void;
      };
    };
    w.__csp = [];
    // 主线程连着忙的最长一段（量性能时打印）
    w.__long = [];
    new w.PerformanceObserver((list) => {
      w.__long.push(...list.getEntries().map((e) => e.duration));
    }).observe({ type: "longtask" });
    w.document.addEventListener("securitypolicyviolation", (e) => {
      const v = e as unknown as { violatedDirective: string; blockedURI: string };
      w.__csp.push(`${v.violatedDirective} ${v.blockedURI}`);
    });
  });
  const outside: string[] = [];
  page.on("request", (r) => {
    if (!/^(file|data|devtools|blob):/.test(r.url())) outside.push(r.url());
  });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await tool(page, `工具 workspace_create_workcopy {"runId":"r1","scope":"hardware/board1"}`);
  await say(page, `工具 plugins_verify_tool_pins {"pluginId":"nexteda.eda-jlceda"}`);
  await asks(page).first().getByRole("button", { name: /^同意/ }).click();
  await expect(log(page)).toContainText("你同意了");
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  if (talk) {
    await say(page, talk);
    await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  }
  const manifest = join(project, ".nexteda", "workcopy", "r1", "hardware", "board1", "board.txt");
  await tool(
    page,
    `工具 nexteda_eda_jlceda__jlceda_apply_changes ${JSON.stringify({ workcopyManifest: manifest, render: true, changes: [] })}`,
  );
  await say(page, `工具 workspace_promote_workcopy {"runId":"r1","expectedEpoch":1}`);
  await expect(pane(page).getByRole("region", { name: /写进你的工程/ })).toBeVisible();
  const sheet = stage(page).getByRole("tabpanel", { name: "原理图" });
  return { app, page, sheet, outside };
}

/** 画布里当前这一面的 SVG 上的元素 */
const shown = (sheet: Locator, selector: string) => sheet.locator(`[data-side][data-shown] ${selector}`);
const cameraOf = (sheet: Locator) =>
  sheet
    .locator("[data-side]")
    .first()
    .evaluate((el) => {
      const t = (el.parentElement as unknown as { style: { transform: string } }).style.transform;
      const m = /translate\(([-\d.]+)px, ([-\d.]+)px\) scale\(([-\d.]+)\)/.exec(t);
      return { x: Number(m?.[1] ?? 0), y: Number(m?.[2] ?? 0), s: Number(m?.[3] ?? 1) };
    });
/** 镜头停稳：读数不再变，而且移动时挂的 `will-change` 已经撤掉（停稳 400 ms 后撤） */
async function settled(sheet: Locator) {
  let last = "";
  await expect
    .poll(
      async () => {
        const moving = await sheet
          .locator("[data-side]")
          .first()
          .evaluate(
            (el) => (el.parentElement as unknown as { style: { willChange: string } }).style.willChange,
          );
        const now = JSON.stringify(await cameraOf(sheet));
        const same = now === last && moving === "";
        last = now;
        return same;
      },
      { intervals: [200] },
    )
    .toBe(true);
  return cameraOf(sheet);
}

test("图纸画布：对准器件区、位号和器件互相指、滚轮拖动键盘、改动处原样其余变淡", async () => {
  const after = realSheet();
  const { app, page, sheet } = await figurePending(
    { before: withoutParts(after, ["C7", "R7", "R8"]), after },
    "看看 U3 和 R7，模组是 ESP32-C3",
  );
  // 内联的 SVG，不是一张图片
  await expect(shown(sheet, "svg")).toHaveCount(1);
  await expect(sheet.locator("img")).toHaveCount(0);
  // 打开时对准有器件的区域：放大过了，器件在画布里，图框的标题栏可以在画面外
  const home = await settled(sheet);
  expect(home.s).toBeGreaterThan(1.02);
  const canvas = sheet.getByRole("group", { name: /原理图（改后）/ });
  const frame = await canvas.boundingBox();
  for (const ref of ["J1", "U1", "U3", "R9", "LED1"]) {
    const box = await shown(sheet, `[data-ref="${ref}"]`).boundingBox();
    expect(box?.x ?? -1, ref).toBeGreaterThanOrEqual((frame?.x ?? 0) - 1);
    expect((box?.x ?? 0) + (box?.width ?? 0), ref).toBeLessThanOrEqual(
      (frame?.x ?? 0) + (frame?.width ?? 0) + 1,
    );
  }
  // 等决定时：改后图上新增的三个原样（连着的导线、网络名一起），其余盖住，画布底下的点阵整面撤掉
  await expect(shown(sheet, "[data-veil]")).toHaveClass(/on/);
  const lit = shown(sheet, "[data-lit]");
  await expect(lit.locator('g[c_partid="part"]')).toHaveCount(3);
  for (const net of ["I2C_SDA", "I2C_SCL"]) await expect(lit).toContainText(net);
  await expect(lit).not.toContainText("USB_DP");
  expect(await lit.locator('polyline[c_partid="wire"]').count()).toBeGreaterThan(0);
  const dots = () =>
    sheet.getByRole("group", { name: /原理图（改后）/ }).evaluate((el) => {
      const g = globalThis as unknown as {
        getComputedStyle(e: unknown, pseudo: string): { opacity: string };
      };
      return g.getComputedStyle(el.parentElement, "::before").opacity;
    });
  await expect.poll(dots).toBe("0");
  // 图框和标题栏不画
  await expect(shown(sheet, '[c_partid="sheet"]')).toBeHidden();
  // 矮窗口里高度是瓶颈：器件仍不钻到缩放按钮和改前改后下面
  await page.setViewportSize({ width: 1440, height: 560 });
  await settled(sheet);
  const zoomBar = await sheet.getByRole("button", { name: "看整张图" }).boundingBox();
  const toggle = await sheet.getByRole("button", { name: "改后" }).boundingBox();
  const spots = await shown(sheet, "[data-ref]").evaluateAll((els) =>
    els.map((el) => el.getBoundingClientRect().toJSON() as { y: number; height: number }),
  );
  for (const spot of spots) {
    expect(spot.y + spot.height).toBeLessThanOrEqual((zoomBar?.y ?? 0) + 1);
    expect(spot.y).toBeGreaterThanOrEqual((toggle?.y ?? 0) + (toggle?.height ?? 0) - 1);
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  await settled(sheet);
  await shot(page, "canvas-pending-diff");

  // 对话里只有图里真有的位号能点；ESP32-C3 里的 C3 不算
  const answer = log(page);
  await expect(answer.getByRole("button", { name: "C3", exact: true })).toHaveCount(0);
  await answer.getByRole("button", { name: "U3", exact: true }).last().click();
  const card = sheet.getByRole("complementary", { name: "器件 U3" });
  await expect(card).toContainText("SHT40-AD1B-R2");
  await expect(card).toContainText("5 个引脚");
  const at = await settled(sheet);
  expect(at.s).toBeGreaterThan(home.s);
  await expect(answer.getByRole("button", { name: "U3", exact: true }).last()).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  await shot(page, "canvas-part");
  // 正看着器件时窗口改了大小：镜头和在新大小上重新点一次的一样
  await page.setViewportSize({ width: 1024, height: 768 });
  const resized = await settled(sheet);
  const u3 = log(page).getByRole("button", { name: "U3", exact: true }).last();
  await u3.click(); // 取消
  await settled(sheet);
  await u3.click();
  const fresh = await settled(sheet);
  for (const axis of ["x", "y", "s"] as const) expect(resized[axis]).toBeCloseTo(fresh[axis], 0);
  await page.setViewportSize({ width: 1440, height: 900 });
  await settled(sheet);

  // Esc 收起，回到器件区；点图上的器件，浮出它是什么
  await canvas.press("Escape");
  await expect(sheet.getByRole("complementary")).toHaveCount(0);
  await settled(sheet);
  await shown(sheet, '[data-ref="U1"]').click({ force: true });
  await expect(sheet.getByRole("complementary", { name: "器件 U1" })).toBeVisible();
  await canvas.press("Escape");
  await expect(sheet.getByRole("complementary")).toHaveCount(0);
  const back = await settled(sheet);
  expect(Math.abs(back.s - home.s)).toBeLessThan(0.01);

  // 滚轮以指针为中心：指针底下那一点不动
  const box = (await canvas.boundingBox()) as { x: number; y: number; width: number; height: number };
  const point = { x: box.width * 0.3, y: box.height * 0.4 };
  await page.mouse.move(box.x + point.x, box.y + point.y);
  await page.mouse.wheel(0, -300);
  const zoomed = await settled(sheet);
  expect(zoomed.s).toBeGreaterThan(back.s * 1.5);
  expect((point.x - zoomed.x) / zoomed.s).toBeCloseTo((point.x - back.x) / back.s, 0);
  expect((point.y - zoomed.y) / zoomed.s).toBeCloseTo((point.y - back.y) / back.s, 0);

  // 拖动 1:1 跟手
  await page.mouse.down();
  await page.mouse.move(box.x + point.x + 60, box.y + point.y + 30, { steps: 6 });
  const held = await cameraOf(sheet);
  expect(held.x - zoomed.x).toBeCloseTo(60, 0);
  expect(held.y - zoomed.y).toBeCloseTo(30, 0);
  await page.waitForTimeout(120); // 停住再松手：不滑
  await page.mouse.up();
  const dropped = await settled(sheet);
  expect(dropped.x).toBeCloseTo(held.x, 0);
  // 甩一下：松手后顺着方向再滑一段
  await page.mouse.down();
  await page.mouse.move(box.x + point.x - 120, box.y + point.y + 30, { steps: 4 });
  const flung = await cameraOf(sheet);
  await page.mouse.up();
  expect((await settled(sheet)).x).toBeLessThan(flung.x - 20);

  // 键盘：加减缩放、方向键移动、0 回器件区
  await canvas.press("0");
  const zero = await settled(sheet);
  expect(Math.abs(zero.s - home.s)).toBeLessThan(0.01);
  await canvas.press("+");
  await canvas.press("ArrowRight");
  const keyed = await settled(sheet);
  expect(keyed.s).toBeCloseTo(zero.s * 1.4, 1);
  expect(keyed.x).toBeLessThan(zero.x);
  // 看整张图，再回到器件区
  await canvas.press("0");
  await sheet.getByRole("button", { name: "看整张图" }).click();
  expect((await settled(sheet)).s).toBeCloseTo(1, 2);
  await expect(shown(sheet, '[c_partid="sheet"]')).toBeVisible();
  await shot(page, "canvas-whole");
  await sheet.getByRole("button", { name: "回到器件区" }).click();

  // 改前图上没有新增的器件，位置不跳（镜头两面共用）
  await sheet.getByRole("button", { name: "改前" }).click();
  await expect(shown(sheet, '[data-ref="C7"]')).toHaveCount(0);
  await expect(sheet.getByRole("group", { name: /原理图（改前）/ })).toBeVisible();
  // 翻到检查页再回来，图还是原来那张（没有重新放）
  await shown(sheet, "svg").evaluate((el) => el.setAttribute("data-kept", ""));
  await stage(page).getByRole("tab", { name: "PCB" }).click();
  await expect(sheet).toHaveCount(0); // 被盖住的页读屏读不到
  // 检查页图还看得见，清单在旁边
  await stage(page).getByRole("tab", { name: "检查" }).click();
  await expect(sheet).toHaveCount(1);
  await expect(shown(sheet, "svg[data-kept]")).toHaveCount(1);
  await stage(page).getByRole("tab", { name: "原理图" }).click();
  await expect(shown(sheet, "svg[data-kept]")).toHaveCount(1);
  await app.close();
});

/** 用例 1 的真实网表：位号 → 引脚号 → 网络（空串是没接） */
function netlist(): Map<string, Map<string, string>> {
  const file = join(REPO, "testcases", "01-mcu-sht40-board", "fixtures", "export", "board.enet");
  const { components } = JSON.parse(readFileSync(file, "utf8")) as {
    components: Record<
      string,
      { props: { Designator: string }; pinInfoMap: Record<string, { net: string }> }
    >;
  };
  return new Map(
    Object.values(components).map((c) => [
      c.props.Designator,
      new Map(Object.entries(c.pinInfoMap).map(([no, pin]) => [no, pin.net])),
    ]),
  );
}

/** 从带给助手的那一句里读回引脚和网络；地符号写作「地」，网表里叫 GND */
function saidPins(line: string): { no?: string; net: string }[] {
  const body = line.replace(/^（图上选中：/, "").replace(/）$/, "");
  const net = (n: string) => (n === "地" ? "GND" : n === "悬空" ? "" : n);
  return body
    .split("；")
    .flatMap((s) => s.split("，"))
    .flatMap((part) => {
      const numbered = /^(.+) 脚 (.+)$/.exec(part);
      if (numbered)
        return (numbered[1] as string).split("、").map((no) => ({ no, net: net(numbered[2] as string) }));
      const plain = /^(两脚接|两脚都接|一脚接|有脚接) (.+)$/.exec(part);
      if (!plain) return [];
      const nets = (plain[2] as string).split("、").map((n) => ({ net: net(n) }));
      return plain[1] === "两脚都接" ? [...nets, ...nets] : nets;
    });
}

test("指着器件说话：引脚和网络与真实网表一处不差；发出去的话带着它，输入框上看得见、能去掉", async () => {
  const truth = netlist();
  const after = realSheet();
  // 改前图：LED_A 的名字不显示，U3 那根线上的 I2C_SDA 被拖到了 LED_A 的线上
  const before = after
    .replace(/<text id="d25621dfef930e4c"[\s\S]*?<\/text>/, "")
    .replace(/<text id="6fdbc53b13689723"[\s\S]*?<\/text>/, (text) =>
      text
        .replaceAll('x="130"', 'x="1050"')
        .replace('y="-250"', 'y="-655"')
        .replace("130, -250", "1050, -655"),
    );
  expect(before.match(/x="1050" y="-655"/g)).toHaveLength(1);
  const { app, page, sheet } = await figurePending({ before, after }, `位号 ${[...truth.keys()].join(" ")}`);
  await settled(sheet);
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  const full = pane(page).getByTitle(/^（图上选中/);
  const remove = pane(page).getByRole("button", { name: "这次不带上选中的器件" });
  await expect(remove).toHaveCount(0);

  // 逐个器件点对话里的位号，拿将要附上的那一句和网表对
  const wrong: string[] = [];
  let connected = 0;
  let found = 0;
  let open = 0;
  const missed: string[] = [];
  for (const [ref, pins] of truth) {
    await log(page).getByRole("button", { name: ref, exact: true }).last().click();
    await expect(full).toHaveAttribute("title", new RegExp(`^（图上选中：${ref}[，；）]`));
    const said = saidPins((await full.getAttribute("title")) ?? "");
    const left = [...pins.values()];
    for (const pin of said) {
      if (pin.no !== undefined) {
        if (pins.get(pin.no) !== pin.net)
          wrong.push(`${ref}.${pin.no} 说 ${pin.net}，网表 ${pins.get(pin.no)}`);
        else if (pin.net) found++;
        else open++;
      } else {
        // 图上不写引脚号：说的网络得是这个器件还没对上的某只脚的
        const at = left.indexOf(pin.net);
        if (at < 0) wrong.push(`${ref} 说接 ${pin.net}，网表是 ${[...pins.values()]}`);
        else {
          left.splice(at, 1);
          found++;
        }
      }
    }
    for (const [no, net] of pins) {
      if (!net) continue;
      connected++;
      const told = said.some((p) => (p.no === undefined ? p.net === net : p.no === no));
      if (!told) missed.push(`${ref}.${no} ${net}`);
    }
  }
  console.log(
    `接了网络的引脚 ${connected}，说对 ${found}，说错 ${wrong.length}，没说 ${missed.length}；悬空 ${open}`,
  );
  expect(wrong).toEqual([]);
  expect(missed).toEqual([]);
  expect({ connected, found }).toEqual({ connected: 79, found: 79 });
  await log(page).getByRole("button", { name: "U3", exact: true }).last().click();
  await log(page).getByRole("button", { name: "U3", exact: true }).last().click(); // 取消
  await expect(remove).toHaveCount(0);

  // 点图上的电阻，输入框上出现这一行；发出去的话带着它，气泡里也看得见
  await settled(sheet);
  await shown(sheet, '[data-ref="R3"]').click({ force: true });
  await expect(pane(page).getByRole("status", { name: "图上选中" })).toHaveText("选中 R3 10kΩ");
  await expect(full).toHaveAttribute(
    "title",
    "（图上选中：R3，10kΩ；两脚接 EN、+3V3；看的是还没同意的改后图）",
  );
  await shot(page, "pointing");
  await pane(page).getByRole("button", { name: "不同意" }).click();
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  // 没同意，工程就是改前图这样：不用再说看的是哪张
  const line = "（图上选中：R3，10kΩ；两脚接 EN、+3V3）";
  await expect(full).toHaveAttribute("title", line);
  const sent = () => {
    const last = gateway.requests.at(-1)?.body.messages.findLast((m) => m.role === "user");
    const content = last?.content;
    return typeof content === "string"
      ? content
      : (content as { text?: string }[]).map((b) => b.text ?? "").join("");
  };
  await say(page, "这个电阻换成 0603");
  await expect.poll(sent).toBe(`这个电阻换成 0603\n${line}`);
  await expect(log(page)).toContainText(`这个电阻换成 0603\n${line}`);
  await log(page).getByText("这个电阻换成 0603", { exact: false }).first().scrollIntoViewIfNeeded();
  await shot(page, "pointing-sent");
  // 接着问同一个器件：照样附上，不然助手分不清是没变还是没选
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  await say(page, "它的功耗呢");
  await expect.poll(sent).toBe(`它的功耗呢\n${line}`);

  // 去掉：这一行没了，图上还亮着；再点一次别的器件，它回来
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  await remove.focus();
  await page.keyboard.press("Enter");
  await expect(remove).toHaveCount(0);
  await expect(field).toBeFocused();
  await expect(shown(sheet, "[data-veil]")).toHaveClass(/on/);
  await say(page, "这个呢");
  await expect.poll(sent).toBe("这个呢");
  await log(page).getByRole("button", { name: "R4", exact: true }).last().click();
  await expect(remove).toHaveCount(1);
  await expect(full).toHaveAttribute("title", /^（图上选中：R4，10kΩ；两脚接 BOOT、\+3V3/);
  // 网络名被拖到别人的线上：不能说 R9 接 I2C_SDA
  await log(page).getByRole("button", { name: "R9", exact: true }).last().click();
  await expect(full).toHaveAttribute("title", /^（图上选中：R9，[^；]+；一脚接 \+3V3）$/);
  // 窄窗口里这一行不撑破输入框。先等镜头停稳：飞到一半改窗口大小，`will-change` 会一直挂着（和这一项无关）
  await settled(sheet);
  await page.setViewportSize({ width: 800, height: 700 });
  await settled(sheet);
  await shot(page, "pointing-narrow");
  // 图写死像素、跟着画布改：写百分比的话，别处一动就把整张图重排一遍
  const sized = () =>
    shown(sheet, "svg").evaluate((svg) => {
      const canvas = svg.closest("[data-side]")?.parentElement?.parentElement?.parentElement;
      return (
        svg.getAttribute("width") === `${canvas?.clientWidth}` &&
        svg.getAttribute("height") === `${canvas?.clientHeight}`
      );
    });
  await expect.poll(sized).toBe(true);
  await app.close();
});

test("检查页和物料页：点结论图上标出器件；料号来自读原理图的工具，点开看得到说它的结论，点物料行跳到图上", async () => {
  const after = realSheet();
  const { app, page, sheet } = await figurePending({ before: after, after });
  await pane(page).getByRole("button", { name: "不同意" }).click();
  await stage(page).getByRole("tab", { name: "检查" }).click();
  await expect(checks(page)).toContainText("还没有检查结论");
  // 还没读过原理图：物料表照图列出位号，料号照实说没读到
  await stage(page).getByRole("tab", { name: "物料" }).click();
  const bom = stage(page).getByRole("tabpanel", { name: "物料" });
  await expect(bom).toContainText("料号还没读到");
  await expect(bom.getByRole("row", { name: /U3/ })).toContainText("还没读到");

  await tool(page, `工具 nexteda_eda_jlceda__jlceda_read_board {"workcopyManifest":"x"}`);
  await expect(bom).not.toContainText("料号还没读到");
  // 值和料号一样的两个电阻并成一行，数量 2
  const pair = bom.getByRole("row", { name: /R7、R8/ });
  await expect(pair).toContainText("C23162");
  await expect(pair).toContainText("0603WAF4701T5E");
  await expect(pair.getByRole("cell").nth(-2)).toHaveText("2");

  await tool(
    page,
    `工具 workspace_record_evidence {"subject":"U3 的供电去耦够不够","verdict":"fail","source":"datasheet","reference":"ESP32-C3 手册 3.2","files":["hardware/board1/board.txt"]}`,
  );
  // 点开一颗料，看得到说它的那条结论；别的料没有
  const more = bom.getByRole("button", { name: "U3 查过的结论" });
  await more.focus();
  await page.keyboard.press("Enter");
  await expect(more).toHaveAttribute("aria-expanded", "true");
  await expect(bom).toContainText("U3 的供电去耦够不够");
  await shot(page, "bom-findings");
  await bom.getByRole("button", { name: "R7、R8 查过的结论" }).click();
  await expect(bom).toContainText("还没有哪条结论写明和它有关");
  await stage(page).getByRole("tab", { name: "检查" }).click();
  await expect(checks(page)).toContainText("没通过 · 对照器件手册原页核的");
  // 点结论：图上标出 U3，仍在检查页
  const finding = checks(page).getByRole("button", { name: /U3 的供电去耦/ });
  await finding.click();
  await expect(finding).toHaveAttribute("aria-pressed", "true");
  await expect(stage(page).getByRole("tab", { name: "检查" })).toHaveAttribute("aria-selected", "true");
  await expect(shown(sheet, "[data-veil]")).toHaveClass(/on/);
  await expect(shown(sheet, '[data-lit] g[c_partid="part"]')).toHaveCount(1);
  await settled(sheet);
  await shot(page, "checks-finding");
  // 检查页不盖器件卡片；说同一个器件的另一条结论不跟着按下
  await expect(sheet.getByRole("complementary")).toHaveCount(0);
  // `user` 级要人确认（#434）：宿主经决策卡问，同意了这一轮才有结果
  const before = await resultCount(page);
  // 选着器件时发的话后面会附一句「图上选中」，假网关按整句认工具脚本：这次不带
  await pane(page).getByRole("button", { name: "这次不带上选中的器件" }).click();
  await say(
    page,
    `工具 workspace_record_evidence {"subject":"U3 离天线够远","verdict":"pass","source":"user","reference":"现场看过","files":["hardware/board1/board.txt"]}`,
  );
  const card = pane(page).locator("[data-decision]");
  await expect(card).toContainText("下面这些是你说过的吗");
  await expect(card).toContainText("原话：现场看过");
  await card.getByRole("button", { name: "同意", exact: true }).click();
  await expect.poll(() => resultCount(page)).toBeGreaterThan(before);
  await expect(checks(page).getByRole("button", { name: /U3 离天线/ })).toHaveAttribute(
    "aria-pressed",
    "false",
  );
  await finding.click();
  await expect(shown(sheet, "[data-veil]")).not.toHaveClass(/on/);

  // 物料行用键盘选中：翻到原理图页，图上标出这两个电阻，焦点在原理图页签上
  await stage(page).getByRole("tab", { name: "物料" }).click();
  await bom.getByRole("button", { name: "R7、R8", exact: true }).focus();
  await page.keyboard.press("Enter");
  await expect(stage(page).getByRole("tab", { name: "原理图" })).toHaveAttribute("aria-selected", "true");
  await expect(stage(page).getByRole("tab", { name: "原理图" })).toBeFocused();
  await expect(shown(sheet, '[data-lit] g[c_partid="part"]')).toHaveCount(2);

  // 页面重载：新接上的端口先收到已经记下的
  await page.reload();
  await stage(page).getByRole("tab", { name: "物料" }).click();
  await expect(bom.getByRole("row", { name: /R7、R8/ })).toContainText("C23162");

  // 用户在 EDA 里改了存盘：没有工具来报，也要说料号可能旧了；照现在的工程建一份副本、重新读过就不说
  const copyAs = async (runId: string) => {
    await tool(page, `工具 workspace_create_workcopy {"runId":"${runId}","scope":"hardware/board1"}`);
    const copy = join(project, ".nexteda", "workcopy", runId, "hardware", "board1", "board.txt");
    return `工具 nexteda_eda_jlceda__jlceda_read_board ${JSON.stringify({ workcopyManifest: copy })}`;
  };
  const read = await copyAs("bom");
  await tool(page, read);
  await expect(bom).not.toContainText("读过之后工程又改过");
  writeFileSync(join(project, "hardware", "board1", "board.txt"), "rev2\n");
  await expect(bom).toContainText("读过之后工程又改过", { timeout: 15_000 });
  // 旧的副本里还是改之前的：看到它先撤掉、再标上，才算真的重新判过
  await tool(page, await copyAs("bom2"));
  await expect(bom).not.toContainText("读过之后工程又改过");
  await tool(page, read);
  await expect(bom).toContainText("读过之后工程又改过");
  await app.close();
});

test("助手崩了：右边的图留着并标明可能不是最新，重启后仍在", async () => {
  const sheet = realSheet();
  const { app, page } = await figurePending({ before: sheet, after: sheet });
  const pid = await app.evaluate(
    ({ app: a }) => a.getAppMetrics().find((m) => m.name === "NextEDA Agent Worker")?.pid,
  );
  process.kill(pid as number);
  await expect(stage(page)).toContainText("可能不是最新");
  await expect(stage(page)).toContainText("写没写进去以工程里的为准");
  // 对话里只留「重新启动」那一块，指引不重复说助手退出了
  await expect(guide(page)).toHaveCount(0);
  await expect(stage(page).locator("[data-side][data-shown] svg")).toHaveCount(1);
  await shot(page, "stage-crashed");
  await andWaitForRestart(app, page, () => pane(page).getByRole("button", { name: "重新启动" }).click());
  await expect(stage(page)).toContainText("可能不是最新");
  await expect(stage(page).locator("[data-side][data-shown] svg")).toHaveCount(1);
  await app.close();
});

test("图纸画布：恶意 SVG 里的脚本、事件、外链一样不生效，策略没有违规", async () => {
  const evil =
    '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 100 100" width="100" height="100" onload="window.__pwned=1">' +
    "<script>window.__pwned=1</script><style>@import url(http://evil.example/a.css);</style>" +
    '<foreignObject width="50" height="50"><img xmlns="http://www.w3.org/1999/xhtml" src="http://evil.example/x" onerror="window.__pwned=1"/></foreignObject>' +
    '<image href="http://evil.example/t.png" width="9" height="9"/>' +
    '<rect width="90" height="90" style="fill:url(http://evil.example/f);stroke:#A00000" onclick="window.__pwned=1"/>' +
    '<a xlink:href="javascript:window.__pwned=1"><circle cx="5" cy="5" r="5"/></a>' +
    '<rect id="ok" x="1" y="1" width="8" height="8" style="stroke:#008800;fill:none"/></svg>';
  const { app, page, sheet, outside } = await figurePending({ before: evil, after: evil });
  await expect(shown(sheet, "svg rect[data-stroke='wire']")).toHaveCount(1);
  const html = await shown(sheet, "svg").evaluate((el) => el.outerHTML);
  for (const bad of [
    "<script",
    "<style",
    "foreignObject",
    "evil.example",
    "javascript",
    "onload",
    "onclick",
    "style=",
  ]) {
    expect(html, bad).not.toContain(bad);
  }
  await shown(sheet, "svg rect").first().click({ force: true });
  expect(
    await page.evaluate(() => {
      const w = globalThis as unknown as { __pwned?: number; __csp: string[] };
      return { pwned: w.__pwned ?? 0, csp: w.__csp };
    }),
  ).toEqual({ pwned: 0, csp: [] });
  expect(outside).toEqual([]);
  await app.close();
});

test("图纸画布：大图分段准备，期间写「正在准备图纸」，做完撤掉", async () => {
  const after = tiled(realSheet(), 8);
  const { pluginsDir, hostBin } = fakeEda(userData);
  for (const side of ["before", "after"]) {
    writeFileSync(join(pluginsDir, "nexteda.eda-jlceda", `${side}.svg`), after);
  }
  const { app, page } = await launch({ NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_HOST_BIN: hostBin });
  // 这句话出现时间短：从头记着有没有出现过
  await page.evaluate(() => {
    const g = globalThis as unknown as {
      __preparing: boolean;
      document: { body: { textContent: string | null } };
      MutationObserver: new (cb: () => void) => { observe(node: unknown, options: object): void };
    };
    g.__preparing = false;
    new g.MutationObserver(() => {
      g.__preparing ||= (g.document.body.textContent ?? "").includes("正在准备图纸");
    }).observe(g.document.body, { childList: true, subtree: true, characterData: true });
  });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await tool(page, `工具 workspace_create_workcopy {"runId":"r1","scope":"hardware/board1"}`);
  await say(page, `工具 plugins_verify_tool_pins {"pluginId":"nexteda.eda-jlceda"}`);
  await asks(page).first().getByRole("button", { name: /^同意/ }).click();
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  const manifest = join(project, ".nexteda", "workcopy", "r1", "hardware", "board1", "board.txt");
  await tool(
    page,
    `工具 nexteda_eda_jlceda__jlceda_apply_changes ${JSON.stringify({ workcopyManifest: manifest, render: true, changes: [] })}`,
  );
  await say(page, `工具 workspace_promote_workcopy {"runId":"r1","expectedEpoch":1}`);
  const sheet = stage(page).getByRole("tabpanel", { name: "原理图" });
  await expect(shown(sheet, "[data-overlay]")).toHaveCount(1);
  await expect(sheet.getByRole("status")).toHaveCount(0);
  expect(await page.evaluate(() => (globalThis as unknown as { __preparing: boolean }).__preparing)).toBe(
    true,
  );
  await app.close();
});

test("等你决定时去了首页：卡上自己带着改前改后的图，点位号就回到图那边", async () => {
  const after = realSheet();
  const { app, page, sheet } = await figurePending({ before: withoutParts(after, ["R7"]), after });
  const card = pane(page).getByRole("region", { name: /写进你的工程/ });
  await expect(card.locator("img")).toHaveCount(0);
  // 右边的图藏起来了，不能让人看不到图就点同意
  await page.getByRole("button", { name: "NextEDA 首页" }).click();
  await expect(card.getByRole("img", { name: "改后的原理图渲染图" })).toBeVisible();
  await shot(page, "decision-on-home");
  await card.getByRole("button", { name: "U1", exact: true }).first().click();
  await expect(page.getByRole("region", { name: "我的板子" })).toHaveCount(0);
  await expect(card.locator("img")).toHaveCount(0);
  await expect(sheet).toBeVisible();
  await app.close();
});

test("决定卡：没有图的改动只写话，改完以后的状态单独一句", async () => {
  const { pluginsDir, hostBin } = fakeEda(userData);
  const { app, page } = await launch({ NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_HOST_BIN: hostBin });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await tool(page, `工具 workspace_create_workcopy {"runId":"r1","scope":"hardware/board1"}`);
  await say(page, `工具 plugins_verify_tool_pins {"pluginId":"nexteda.eda-jlceda"}`);
  await asks(page).first().getByRole("button", { name: /^同意/ }).click();
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  const manifest = join(project, ".nexteda", "workcopy", "r1", "hardware", "board1", "board.txt");
  await tool(
    page,
    `工具 nexteda_eda_jlceda__jlceda_apply_pcb ${JSON.stringify({ workcopyManifest: manifest })}`,
  );
  await say(page, `工具 workspace_promote_workcopy {"runId":"r1","expectedEpoch":1}`);
  const card = pane(page).getByRole("region", { name: /写进你的工程/ });
  await expect(card.getByRole("heading", { level: 2 })).toHaveText("把改动写进你的工程？");
  await expect(card).toContainText("移动了器件：U1");
  await expect(card).toContainText("铺铜：GND（底层）");
  await expect(card).toContainText("改完以后：连线都接上了。");
  await expect(card).toContainText("改完读回：走线 0 → 34 段");
  await expect(card.locator("img")).toHaveCount(0);
  // 用户同意的还是宿主给的原文，一个字没换
  await card.locator("details summary").click();
  await expect(card.locator("pre")).toContainText("sha256");
  await shot(page, "decision-pcb");
  await card.getByRole("button", { name: "不同意" }).click();
  await app.close();
});

/** 量一段操作期间每一帧隔了多久（真窗口里的 rAF），返回中位、95%、最长（毫秒） */
async function frames(page: Page, act: () => Promise<unknown>) {
  await page.evaluate(() => {
    const w = globalThis as unknown as {
      __f: number[];
      __round: number;
      requestAnimationFrame(f: (t: number) => void): void;
    };
    w.__f = [];
    // 每次量换一个轮次：上一次的回调链看到轮次变了就停，不会几条链一起往里记
    w.__round = (w.__round ?? 0) + 1;
    const round = w.__round;
    let last = 0;
    const tick = (t: number) => {
      if (last) w.__f.push(t - last);
      last = t;
      if (w.__round === round) w.requestAnimationFrame(tick);
    };
    w.requestAnimationFrame(tick);
  });
  await act();
  return page.evaluate(() => {
    const w = globalThis as unknown as { __f: number[]; __round: number };
    w.__round++;
    const sorted = [...w.__f].sort((a, b) => a - b);
    const at = (q: number) => Number((sorted[Math.floor((sorted.length - 1) * q)] ?? 0).toFixed(1));
    return { n: sorted.length, p50: at(0.5), p95: at(0.95), max: at(1) };
  });
}

const FAB = join(REPO, "testcases", "01-mcu-sht40-board", "fixtures", "export", "mfg");
const button = (page: Page, name: string) => stage(page).getByRole("button", { name, exact: true });

test("写进工程的原理图：刷新、重开都还在，工程又改过就说", async () => {
  const after = realSheet();
  const { app, page, sheet } = await figurePending({ before: withoutParts(after, ["R7"]), after });
  // 上一张卡刚答完的一小会儿里点「同意」不算，没算上就再点
  const card = pane(page).getByRole("region", { name: /写进你的工程/ });
  await expect(async () => {
    await card.getByRole("button", { name: /^同意/ }).click({ timeout: 1000 });
    await expect(card).toHaveCount(0, { timeout: 1000 });
  }).toPass();
  await expect(sheet).toContainText("你同意了这处改动。");
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  const kept = () => stage(page).getByRole("tabpanel", { name: "原理图" });
  // 刷新以后，这次问过的那张卡没了，图还在
  await page.reload();
  await expect(kept()).toContainText("上次写进工程的原理图。");
  await expect(shown(kept(), '[data-ref="R7"]')).toBeVisible();
  await expect(kept().getByRole("button", { name: "改前" })).toHaveCount(0);
  await app.close();

  const again = await launch();
  const back = stage(again.page).getByRole("tabpanel", { name: "原理图" });
  await expect(back).toContainText("上次写进工程的原理图。");
  await expect(back).not.toContainText("之后工程又改过");
  await expect(shown(back, '[data-ref="R7"]')).toBeVisible();
  await shot(again.page, "sheet-kept");
  writeFileSync(join(project, "hardware", "board1", "board.txt"), "用户自己改的\n");
  await expect(back).toContainText("之后工程又改过，这是改之前的样子。");
  // 首页摆的也是它
  await again.page.getByRole("button", { name: "NextEDA 首页" }).click();
  await expect(again.page.getByRole("region", { name: "我的板子" }).locator("img")).toBeVisible();
  await again.app.close();
});

test("PCB 页和外观页：用例 1 的真实生产文件画出来，图层能开关、器件和对话互指、正反面、改过就标旧", async () => {
  cpSync(FAB, join(project, "fab"), { recursive: true });
  const { app, page } = await launch({ NEXTEDA_HOST_BIN: hostWithNode(userData) });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await say(page, `工具 plugins_verify_tool_pins {"pluginId":"nexteda.mfg-check"}`);
  await asks(page).first().getByRole("button", { name: /^同意/ }).click();
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  await tool(
    page,
    `工具 nexteda_mfg_check__mfg_draw_board ${JSON.stringify({ gerberDir: join(project, "fab") })}`,
  );

  // 画好就翻过来，对准整块板子
  const tab = (name: string) => stage(page).getByRole("tab", { name, exact: true });
  await expect(tab("PCB")).toHaveAttribute("aria-selected", "true");
  const pcb = stage(page).getByRole("tabpanel", { name: "PCB" });
  await expect(pcb.locator("svg [data-ref]")).toHaveCount(25);
  await shot(page, "pcb");
  // 图层：关掉顶层，顶层就不画；「更多图层」里有阻焊
  const top = pcb.locator("g.layer-top-copper");
  await expect(top).toBeVisible();
  await button(page, "顶层").click();
  await expect(top).toBeHidden();
  await button(page, "顶层").click();
  await button(page, "更多图层").click();
  await expect(button(page, "顶层阻焊")).toHaveAttribute("aria-pressed", "false");
  await button(page, "收起").click();

  // 对话里的位号点得动，板子上框出来，留在这一页；再点板子上的别的件换过去
  await say(page, "看看 U2 和 C1");
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  await log(page).getByRole("button", { name: "U2", exact: true }).last().click();
  await expect(tab("PCB")).toHaveAttribute("aria-selected", "true");
  const card = pcb.getByRole("complementary");
  await expect(card).toContainText("U2");
  await expect(pcb.locator("[data-frame]")).toHaveCount(1);
  await page.waitForTimeout(800);
  const framed = async () => {
    const [frame, spot] = await Promise.all([
      pcb.locator("[data-frame]").boundingBox(),
      pcb.locator('[data-ref="U2"]').boundingBox(),
    ]);
    return Math.max(
      ...(["x", "y", "width", "height"] as const).map((k) => Math.abs((frame?.[k] ?? 0) - (spot?.[k] ?? 99))),
    );
  };
  expect(await framed()).toBeLessThan(1.5);
  await shot(page, "pcb-picked");
  await expect(pane(page)).toContainText("选中 U2");
  await pcb.locator('[data-ref="C1"]').click({ force: true });
  await expect(card).toContainText("C1");
  await page.keyboard.press("Escape");

  // 外观：正反两面；没选过阻焊颜色照实说
  await tab("外观").click();
  const look = stage(page).getByRole("tabpanel", { name: "外观" });
  await expect(look.getByRole("group", { name: /板子正面/ })).toBeVisible();
  await expect(look).toContainText("阻焊颜色还没选");
  await shot(page, "look-top");
  await button(page, "背面").click();
  await expect(look.getByRole("group", { name: /板子背面/ })).toBeVisible();
  await page.setViewportSize({ width: 1000, height: 640 });
  await page.waitForTimeout(300);
  await shot(page, "look-bottom");
  // 小窗口里，左下角的图层开关和右下角的缩放按钮不叠在一起
  await tab("PCB").click();
  await button(page, "更多图层").click();
  const [layers, bar] = await Promise.all([
    pcb.getByRole("group", { name: "图层" }).boundingBox(),
    button(page, "看整块板子").boundingBox(),
  ]);
  const apart =
    (layers?.x ?? 0) + (layers?.width ?? 9e9) <= (bar?.x ?? 0) ||
    (bar?.y ?? 0) + (bar?.height ?? 9e9) <= (layers?.y ?? 0);
  expect(apart).toBe(true);
  // 八页都看得见，指示条滑到当前页下面停住
  const [area, last] = await Promise.all([
    stage(page).boundingBox(),
    stage(page).getByRole("tab").last().boundingBox(),
  ]);
  expect((last?.x ?? 9e9) + (last?.width ?? 0)).toBeLessThanOrEqual((area?.x ?? 0) + (area?.width ?? 0));
  const markOff = async () => {
    const [mine, mark] = await Promise.all([
      tab("PCB").boundingBox(),
      stage(page).locator("[role=tablist] > span").boundingBox(),
    ]);
    return Math.abs((mine?.x ?? 0) - (mark?.x ?? 99));
  };
  await expect.poll(markOff).toBeLessThan(1.5);
  await shot(page, "pcb-small");
  await button(page, "收起").click();
  await page.setViewportSize({ width: 1440, height: 900 });
  await tab("外观").click();

  // 生产文件又改过：图留着，说清楚，能让助手重新画
  await expect(look).not.toContainText("工程又改过");
  const silk = join(project, "fab", "Gerber_TopSilkscreenLayer.GTO");
  writeFileSync(silk, `${readFileSync(silk, "utf8")}\n`);
  await expect(look).toContainText("画完以后工程又改过", { timeout: 30_000 });
  await tab("PCB").click();
  await expect(pcb).toContainText("画完以后工程又改过");
  await shot(page, "pcb-edited");
  await button(page, "重新画").click();
  await expect(log(page)).toContainText("再画出板子给我看");
  await app.close();

  // 关掉重开：不用再画，上次的板子还在，也还记得它是改之前的
  const again = await launch({ NEXTEDA_HOST_BIN: hostWithNode(userData) });
  const back = stage(again.page).getByRole("tabpanel", { name: "PCB" });
  await expect(back.locator("svg [data-ref]")).toHaveCount(25, { timeout: 30_000 });
  await expect(back).toContainText("画完以后工程又改过", { timeout: 30_000 });
  await shot(again.page, "pcb-reopened");

  // 点「NextEDA」到首页：摆着刚才这块；回来时图放大到哪还在哪
  const width = async () => Math.round((await back.locator('[data-ref="U1"]').boundingBox())?.width ?? 0);
  const fitted = await width();
  await button(again.page, "放大").click();
  await expect.poll(width).toBeGreaterThan(fitted * 1.38);
  const banner = again.page.getByRole("banner");
  await banner.getByRole("button", { name: "NextEDA 首页" }).click();
  const boards = again.page.getByRole("region", { name: "我的板子" });
  await expect(boards.locator("img")).toBeVisible();
  await expect(boards).toContainText("10 mm");
  await expect(back).toBeHidden();
  await shot(again.page, "home-from-board");
  await boards.getByRole("listitem").getByRole("button").click();
  await expect(back).toBeVisible();
  await expect.poll(width).toBeGreaterThan(fitted * 1.38);
  await again.app.close();
});

/** 打开项目，装着一个只会照格式画板子的插件；`big` 是让它交出来的图 */
async function openDrawerProject(big?: string) {
  const pluginsDir = join(userData, "plugins");
  writePlugin(
    join(pluginsDir, "test.drawer"),
    { "drawer.mjs": fixture("board", "drawer.mjs"), ...(big ? { "big.svg": big } : {}) },
    {
      id: "test.drawer",
      name: "画板子的（e2e）",
      entry: "drawer.mjs",
      permissions: { filesystem: "none", output: "run-dir", network: "none", externalBinary: ["node"] },
    },
  );
  const { app, page } = await launch({
    NEXTEDA_PLUGINS_DIR: pluginsDir,
    NEXTEDA_HOST_BIN: hostWithNode(userData),
  });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await say(page, `工具 plugins_verify_tool_pins {"pluginId":"test.drawer"}`);
  await asks(page).first().getByRole("button", { name: /^同意/ }).click();
  await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  return { app, page };
}

test("PCB 页：别的插件照格式画的也能用；图里夹带的脚本和外链不生效，读不到运行目录外面", async () => {
  const { app, page } = await openDrawerProject();
  const outside: string[] = [];
  page.on("request", (r) => {
    if (!/^(file|data|devtools|blob):/.test(r.url())) outside.push(r.url());
  });
  await tool(page, "工具 test_drawer__draw {}");
  const pcb = stage(page).getByRole("tabpanel", { name: "PCB" });
  // 空的层不列；不认得的层照原名，收在「更多图层」里
  const layers = pcb.getByRole("group", { name: "图层" });
  await expect(layers.getByRole("button")).toHaveText(["顶层", "内层 1", "底层", "更多图层"]);
  await button(page, "更多图层").click();
  await button(page, "heat").click();
  await expect(pcb.locator("g.layer-heat")).toBeVisible();
  // 压在大件框里的小件点得到
  for (const ref of ["R1", "U1"]) {
    const box = (await pcb.locator(`[data-ref="${ref}"]`).boundingBox()) as { x: number; y: number };
    await page.mouse.click(box.x + 4, box.y + 4);
    await expect(pcb.getByRole("complementary")).toContainText(ref);
    await page.keyboard.press("Escape");
    await page.waitForTimeout(800);
  }
  await expect(pcb.locator("script, style, [onload], [href]")).toHaveCount(0);
  expect(await page.evaluate(() => (globalThis as { __pwned?: number }).__pwned)).toBeUndefined();
  expect(outside).toEqual([]);
  await stage(page).getByRole("tab", { name: "外观" }).click();
  await expect(stage(page).getByRole("tabpanel", { name: "外观" })).toContainText("还没有外观图");
  await app.close();
});

// 只在量性能时跑：NEXTEDA_PERF=1，单独跑，别和别的重任务并行
for (const [name, copies] of [
  ["用例 1 的图（25 个器件）", 1],
  ["合成图（200 个器件）", 8],
  ["合成图（1000 个器件）", 40],
] as const) {
  test(`图纸画布帧时间：${name}`, async () => {
    test.skip(!process.env.NEXTEDA_PERF, "量性能时设 NEXTEDA_PERF=1");
    test.setTimeout(240_000);
    const after = copies === 1 ? realSheet() : tiled(realSheet(), copies);
    const start = Date.now();
    const { app, page, sheet } = await figurePending({ before: after, after });
    page.on("console", (m) => m.text().startsWith("T ") && console.log(m.text()));
    await expect(shown(sheet, "[data-overlay]")).toHaveCount(1);
    console.log(
      `${name}：${(after.length / 1e6).toFixed(2)} MB，器件 ${await shown(sheet, "[data-ref]").count()}，整个流程 ${Date.now() - start} ms`,
    );
    const longest = await page.evaluate(() =>
      Math.round(Math.max(0, ...(globalThis as unknown as { __long: number[] }).__long)),
    );
    console.log(`准备图纸时主线程最长连着忙 ${longest} ms`);
    await settled(sheet);
    const canvas = sheet.getByRole("group", { name: /原理图/ });
    const box = (await canvas.boundingBox()) as { x: number; y: number; width: number; height: number };
    const [cx, cy] = [box.x + box.width / 2, box.y + box.height / 2];
    await page.mouse.move(cx, cy);
    console.log(
      "滚轮缩放",
      await frames(page, async () => {
        for (const dy of [-200, -200, -200, -200, 200, 200, 200, 200, -300, 300]) {
          await page.mouse.wheel(0, dy);
          await page.waitForTimeout(120);
        }
        await page.waitForTimeout(600);
      }),
    );
    console.log(
      "拖动和甩",
      await frames(page, async () => {
        for (let round = 0; round < 4; round++) {
          await page.mouse.move(cx, cy);
          await page.mouse.down();
          const dir = round % 2 ? 1 : -1;
          for (let i = 1; i <= 30; i++) await page.mouse.move(cx + dir * i * 8, cy + dir * i * 4);
          await page.mouse.up();
          await page.waitForTimeout(400);
        }
      }),
    );
    console.log(
      "飞到器件再回来",
      await frames(page, async () => {
        for (let i = 0; i < 4; i++) {
          await shown(sheet, "[data-ref]").nth(i).click({ force: true });
          await page.waitForTimeout(700);
          await canvas.press("Escape");
          await page.waitForTimeout(700);
        }
      }),
    );
    console.log(
      "翻页再回来",
      await frames(page, async () => {
        for (let i = 0; i < 4; i++) {
          await stage(page).getByRole("tab", { name: "检查" }).click();
          await page.waitForTimeout(300);
          await stage(page).getByRole("tab", { name: "原理图" }).click();
          await page.waitForTimeout(300);
        }
      }),
    );
    await app.close();
  });
}

for (const [name, copies] of [
  ["用例 1 的板子（25 个器件）", 1],
  ["合成的板子（300 个器件）", 12],
] as const) {
  test(`板子画布帧时间：${name}`, async () => {
    test.skip(!process.env.NEXTEDA_PERF, "量性能时设 NEXTEDA_PERF=1");
    const big = await realBoard(copies);
    const { app, page } = await openDrawerProject(big);
    const start = Date.now();
    await tool(page, "工具 test_drawer__draw {}");
    const pcb = stage(page).getByRole("tabpanel", { name: "PCB" });
    await expect(pcb.locator("[data-ref]")).toHaveCount(25 * copies);
    console.log(`${name}：${(big.length / 1e6).toFixed(2)} MB，从画到看见 ${Date.now() - start} ms`);
    await page.waitForTimeout(1000);
    const canvas = pcb.getByRole("group", { name: /^PCB/ });
    const box = (await canvas.boundingBox()) as { x: number; y: number; width: number; height: number };
    const [cx, cy] = [box.x + box.width / 2, box.y + box.height / 2];
    await page.mouse.move(cx, cy);
    console.log(
      "滚轮缩放",
      await frames(page, async () => {
        for (const dy of [-200, -200, -200, -200, 200, 200, 200, 200, -300, 300]) {
          await page.mouse.wheel(0, dy);
          await page.waitForTimeout(120);
        }
        await page.waitForTimeout(600);
      }),
    );
    console.log(
      "拖动和甩",
      await frames(page, async () => {
        for (let round = 0; round < 4; round++) {
          await page.mouse.move(cx, cy);
          await page.mouse.down();
          const dir = round % 2 ? 1 : -1;
          for (let i = 1; i <= 30; i++) await page.mouse.move(cx + dir * i * 8, cy + dir * i * 4);
          await page.mouse.up();
          await page.waitForTimeout(400);
        }
      }),
    );
    console.log(
      "飞到器件再回来",
      await frames(page, async () => {
        for (let i = 0; i < 4; i++) {
          await pcb.locator("[data-ref]").nth(i).click({ force: true });
          await page.waitForTimeout(700);
          await canvas.press("Escape");
          await page.waitForTimeout(700);
        }
      }),
    );
    await app.close();
  });
}

const guide = (page: Page) => page.getByRole("region", { name: "开始之前" });

test("第一次打开：没填密钥、没开项目，各有一句话和能点的下一步；关于里说明第三方许可声明在开发环境没有", async () => {
  const { app, page } = await launch({ ANTHROPIC_API_KEY: "" });
  await expect(guide(page)).toBeVisible();
  // 没密钥：助手进程起来了但回答不了，状态不能写「就绪」
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("还不能回答：没填密钥");
  await expect(guide(page)).toContainText("还没有 Anthropic（Claude） 的密钥");
  await expect(guide(page)).toContainText("还没有打开项目，助手读不到你的工程文件");
  // 首页的输入框里已经有打开按钮，指引里不放第二个
  await expect(guide(page).getByRole("button", { name: "选项目文件夹" })).toHaveCount(0);
  await shot(page, "guide-first-run");

  await guide(page).getByRole("button", { name: "填写密钥" }).click();
  const dlg = page.getByRole("dialog");
  await expect(dlg).toBeVisible();
  await dlg.getByRole("button", { name: "查看第三方许可声明" }).click();
  await expect(dlg).toContainText("开发环境里没有这份文件");
  await shot(page, "guide-about");
  await dlg.getByRole("button", { name: "取消" }).click();

  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  // 做完的不再占地方
  await expect(guide(page)).not.toContainText("项目文件夹");
  await app.close();
});

test("插件都没授权：指引带到项目菜单里的「授权」，授权一个就不再提；嘉立创插件自己的页面说没装和怎么办", async () => {
  const pluginsDir = join(userData, "plugins");
  cpSync(join(PLUGINS, "eda-jlceda"), join(pluginsDir, "eda-jlceda"), { recursive: true });
  // 跑测试的电脑上可能真装着嘉立创：让它找一个谁都没有的程序
  const manifest = join(pluginsDir, "eda-jlceda", "nexteda-plugin.json");
  const said = JSON.parse(readFileSync(manifest, "utf8"));
  said.permissions.programs["lceda-pro"] = ["nexteda-e2e-not-installed"];
  writeFileSync(manifest, JSON.stringify(said, null, 2));
  const { app, page } = await launch({ NEXTEDA_PLUGINS_DIR: pluginsDir });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await expect(guide(page)).toContainText("有 1 个插件还没经你授权");
  await expect(guide(page)).toContainText("只读项目里也能授权");
  await shot(page, "guide-plugins-readonly");
  await trustProject(app, page);
  await expect(guide(page)).toContainText("有 1 个插件还没经你授权");
  await expect(guide(page)).not.toContainText("只读");

  await guide(page).getByRole("button", { name: "去授权" }).click();
  const authorize = plugins(page).getByRole("button", { name: "授权", exact: true });
  await expect(authorize).toBeFocused();
  await shot(page, "guide-plugins-menu");
  await authorize.click();
  await asks(page).first().getByRole("button", { name: /^同意/ }).click();
  await expect(guide(page)).toHaveCount(0);

  await openProjectMenu(page);
  await plugins(page).getByRole("button", { name: "打开「嘉立创EDA」" }).click();
  const status = inside(page, "嘉立创EDA");
  // 真插件、真宿主去找，找不到，页面把原因说成人话
  await expect(status.getByRole("heading", { name: "现在用不了" })).toBeVisible({ timeout: 60_000 });
  await expect(status.getByRole("status")).toContainText("没找到嘉立创EDA 专业版");
  await expect(status.locator("pre")).toBeHidden();
  await expect(status.getByRole("button", { name: "重新检查" })).toBeEnabled();
  await shot(page, "jlceda-status");
  await app.close();
});

test("插件还没授权时点「先不管」：不再提，重开也不提", async () => {
  const { pluginsDir, hostBin } = fakeEda(userData);
  const env = { NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_HOST_BIN: hostBin };
  const first = await launch(env);
  await andWaitForRestart(first.app, first.page, () =>
    first.page.getByRole("button", { name: "打开项目文件夹" }).click(),
  );
  await guide(first.page).getByRole("button", { name: "先不管" }).click();
  await expect(guide(first.page)).toHaveCount(0);
  await first.app.close();
  const again = await launch(env);
  await openProjectMenu(again.page);
  await expect(plugins(again.page)).toContainText("还没有授权");
  await expect(guide(again.page)).toHaveCount(0);
  await again.app.close();
});

test("授权记录写不进去：说没有授权成功和原因，可以再点", async () => {
  const { pluginsDir, hostBin } = fakeEda(userData);
  const dataDir = mkdtempSync(join(tmpdir(), "nexteda-blocked-"));
  const { app, page } = await launch({
    NEXTEDA_PLUGINS_DIR: pluginsDir,
    NEXTEDA_HOST_BIN: hostBin,
    NEXTEDA_DATA_DIR: dataDir,
  });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await expect(guide(page).getByRole("button", { name: "去授权" })).toBeVisible();
  // 授权记录要写的位置被一个同名目录占住
  const [key] = readdirSync(join(dataDir, "readonly"));
  mkdirSync(join(dataDir, "readonly", key as string, "mcp-pins.json"), { recursive: true });
  await guide(page).getByRole("button", { name: "去授权" }).click();
  await plugins(page).getByRole("button", { name: "授权", exact: true }).click();
  // 宿主可能先问人、写的时候才失败，也可能查记录时就失败
  const agree = asks(page).first().getByRole("button", { name: /^同意/ });
  await expect(agree.or(pane(page).getByRole("alert"))).toBeVisible();
  if (await agree.isVisible()) await agree.click();
  const alert = pane(page).getByRole("alert");
  await expect(alert).toContainText("没有授权成功。");
  // 原话收着，点开能看、能复制
  await expect(alert.locator("pre")).toBeHidden();
  await alert.getByText("技术细节").click();
  const raw = (await alert.locator("pre").textContent()) ?? "";
  expect(raw.trim()).not.toBe("");
  await alert.getByRole("button", { name: "复制" }).click();
  await expect(alert).toContainText("已复制");
  expect(await app.evaluate(({ clipboard }) => clipboard.readText())).toBe(raw);
  await expect(guide(page).getByRole("button", { name: "去授权" })).toBeEnabled();
  await expect(pane(page)).not.toContainText("还在处理");
  await shot(page, "authorize-failed");
  await app.close();
});

test("挨着的几步收成一行，点开看每一步；助手崩了右边的图留着并标明", async () => {
  const calls = ["workspace_status", "workspace_list_files", "plugins_list"];
  await gateway.close();
  gateway = await startGateway((said, done) =>
    said.includes("看看工程")
      ? done < calls.length
        ? { tool: calls[done] as string, input: {} }
        : { say: "看完了。" }
      : undefined,
  );
  const { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await say(page, "看看工程");
  await expect(log(page)).toContainText("看完了");
  const folded = log(page)
    .locator("summary")
    .filter({ hasText: /做了 3 步|共 3 步/ });
  await expect(folded).toBeVisible();
  await expect(log(page).getByText("查看工程状态")).toBeHidden();
  await folded.click();
  await expect(log(page).getByText("查看工程状态")).toBeVisible();
  await expect(log(page).getByText("查看插件")).toBeVisible();
  // 外层展开，里层每一步没展开：箭头只有外层朝下
  const turned = (summary: typeof folded) =>
    summary
      .locator("span")
      .first()
      .evaluate((el) => {
        const style = (
          globalThis as unknown as { getComputedStyle: (e: unknown) => { transform: string } }
        ).getComputedStyle(el);
        return style.transform !== "none";
      });
  const inner = log(page).locator("summary").filter({ hasText: "查看插件" });
  await expect.poll(() => turned(folded)).toBe(true);
  expect(await turned(inner)).toBe(false);
  await inner.click();
  await expect.poll(() => turned(inner)).toBe(true);
  await app.close();
});

test("回复写到一半撞上输出上限：自动接着写，界面上是完整的一条，重开还在", async () => {
  let { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await say(page, "写很长");
  await expect(log(page)).toContainText("上拉电阻 R1 需要改成 4.7 kΩ。");
  await expect(page.getByRole("button", { name: "停止" })).toBeHidden();
  await expect(log(page)).not.toContainText("NextEDA]");
  await shot(page, "reply-continued");
  await app.close();
  ({ app, page } = await launch());
  await expect(log(page)).toContainText("上拉电阻 R1 需要改成 4.7 kΩ。");
  await expect(log(page)).not.toContainText("NextEDA]");
  await app.close();
});

test("只读项目里授权：项目里一个文件都不写；记在应用缓存里，信任后要再授权一次", async () => {
  const { pluginsDir, hostBin } = fakeEda(userData);
  const { app, page } = await launch({ NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_HOST_BIN: hostBin });
  const files = (dir: string, rel = ""): string[] =>
    readdirSync(join(dir, rel), { withFileTypes: true }).flatMap((e) => {
      const path = rel ? `${rel}/${e.name}` : e.name;
      return e.isDirectory()
        ? [`${path}/`, ...files(dir, path)]
        : [`${path} ${statSync(join(dir, path)).mtimeMs}`];
    });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await expect(projectButton(page)).toContainText("只读");
  const before = files(project);

  await openProjectMenu(page);
  await plugins(page).getByRole("button", { name: "授权", exact: true }).click();
  await asks(page).first().getByRole("button", { name: /^同意/ }).click();
  await openProjectMenu(page);
  await expect(plugins(page)).toContainText("已授权");
  expect(files(project)).toEqual(before); // 零侵入：钉住表在应用缓存里

  // 两种模式的钉住表分开：信任后要再授权一次（指引里已经说了）
  await trustProject(app, page);
  await expect(guide(page)).toContainText("插件还没经你授权");
  await openProjectMenu(page);
  await expect(plugins(page).getByRole("button", { name: "授权" })).toBeVisible();
  // 授权记录写在本次测试的目录里，不是用户真实的数据目录（playwright.config.ts）
  const dataDir = process.env.NEXTEDA_DATA_DIR as string;
  expect(dataDir.startsWith(tmpdir())).toBe(true);
  expect(existsSync(join(dataDir, "readonly"))).toBe(true);
  await app.close();
});

test("项目菜单里授权插件：没授权的插件有「授权」入口，同意后变成已授权", async () => {
  const { pluginsDir, hostBin } = fakeEda(userData);
  const { app, page } = await launch({ NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_HOST_BIN: hostBin });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);

  await openProjectMenu(page);
  await expect(plugins(page)).toContainText("还没有授权：授权后助手才能用它的工具");
  await shot(page, "plugin-authorize");
  await plugins(page).getByRole("button", { name: "授权" }).click();
  const card = asks(page).first();
  await expect(card).toContainText("授权插件的工具");
  await card.getByRole("button", { name: /^同意/ }).click();
  await openProjectMenu(page);
  await expect(plugins(page)).toContainText("已授权");
  await expect(plugins(page).getByRole("button", { name: "授权" })).toHaveCount(0);
  await app.close();
});

test("授权的卡还没答、没有一轮在跑：关窗口先问，同意了就关", async () => {
  const { pluginsDir, hostBin } = fakeEda(userData);
  const { app, page } = await launch({ NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_HOST_BIN: hostBin });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await openProjectMenu(page);
  await plugins(page).getByRole("button", { name: "授权" }).click();
  await expect(asks(page)).toHaveCount(1);

  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.close());
  const ask = page.getByRole("dialog", { name: "停下正在做的事，关掉窗口吗？" });
  await expect(ask).toContainText("有一件事还在等你决定，停下的话它就作废了。");
  // 点了之后卡还在，页面仍会报「会丢」：不能再问一遍
  const gone = app.waitForEvent("close");
  // 一点窗口就没了，点击这个动作自己等不到回话；关没关掉看下一行
  await ask
    .getByRole("button", { name: "停下并关掉" })
    .click()
    .catch(() => {});
  await gone;
});

/** 一个市场文件夹，里面有一个插件；再调一次就是上架新版本 */
function listInMarket(market: string, version: string, sequence: number, manifest = {}) {
  writePlugin(
    join(market, "parts"),
    { "parts.md": `# ${version}\n` },
    {
      id: "liwei.parts",
      name: "公司常用料",
      description: "选料时先看这份清单",
      kind: "pack",
      version,
      permissions: { filesystem: "none", network: "none" },
      ...manifest,
    },
  );
  const env = { ...process.env, NEXTEDA_DATA_DIR: join(market, "..", "checking") };
  const checked = JSON.parse(
    execFileSync(HOST_BIN, ["plugin-check", join(market, "parts")], { env, encoding: "utf8" }),
  );
  const { id, name, description, permissions } = checked.manifest;
  const published = new Date().toISOString();
  const listed = {
    id,
    name,
    description,
    version,
    digest: checked.digest,
    permissions,
    published,
    source: "parts",
  };
  writeFileSync(
    join(market, "marketplace.json"),
    JSON.stringify({ schemaVersion: 3, sequence, plugins: [listed] }),
  );
}

test("插件页：加市场、装、更新、停用、卸载，装和加都先问；装上的项目里马上有；坏的说哪里不对", async () => {
  const market = join(userData, "公司 市场");
  mkdirSync(market, { recursive: true });
  listInMarket(market, "1.0.0", 1);
  const pluginsDir = join(userData, "plugins");
  mkdirSync(pluginsDir, { recursive: true });
  const { app, page } = await launch({
    NEXTEDA_PLUGINS_DIR: pluginsDir,
    NEXTEDA_HOST_BIN: hostWithNode(userData),
    NEXTEDA_DATA_DIR: join(userData, "data"),
  });
  const shop = page.getByRole("main", { name: "插件" });
  const dialog = page.getByRole("dialog");
  const toggle = page.getByRole("banner").getByRole("button", { name: "插件" });
  const row = shop.getByRole("listitem").filter({ hasText: "公司常用料" });

  // 没开项目也能用
  await toggle.click();
  await shop.getByLabel("加一个市场").fill(market);
  await shop.getByRole("button", { name: "加一个市场" }).click();
  await expect(dialog).toContainText("里面有 1 个插件");
  await dialog.getByRole("button", { name: "添加" }).click();
  await expect(row).toContainText("没有人审过");
  await shot(page, "shop-market");
  await row.getByRole("button", { name: "安装" }).click();
  await expect(dialog).toContainText("安装「公司常用料」1.0.0？");
  await expect(dialog).toContainText("看你的项目、联网、改你的文件、运行别的程序");
  await shot(page, "shop-ask");
  await page.keyboard.press("Escape"); // 关掉就是不装
  await expect(dialog).toHaveCount(0);
  await expect(row.getByRole("button", { name: "安装" })).toBeEnabled();
  await row.getByRole("button", { name: "安装" }).click();
  await dialog.getByRole("button", { name: "安装" }).click();
  await expect(row).toContainText("已装");

  await shop.getByRole("button", { name: "返回" }).click();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await openProjectMenu(page);
  await expect(plugins(page)).toContainText("公司常用料 1.0.0");

  // 上架了新版本：打开插件页就看得到，更新后开着的项目里跟着换
  listInMarket(market, "1.1.0", 2);
  await toggle.click();
  await expect(row).toContainText("上架不到一天");
  await row.getByRole("button", { name: "现在就更新" }).click();
  await expect(dialog).toContainText("更新「公司常用料」到 1.1.0？");
  await dialog.getByRole("button", { name: "更新" }).click();
  await expect(row).toContainText("已装");
  await openProjectMenu(page);
  await expect(plugins(page)).toContainText("公司常用料 1.1.0");
  await page.keyboard.press("Escape");

  await shop.getByRole("button", { name: "我的" }).click();
  await shot(page, "shop-mine");
  const using = shop.getByRole("switch", { name: "使用「公司常用料」" });
  await using.click();
  await expect(using).not.toBeChecked();
  await openProjectMenu(page);
  await expect(plugins(page)).toContainText("没有加载插件");
  await page.keyboard.press("Escape");
  await using.click();
  await expect(using).toBeChecked();
  await row.getByRole("button", { name: "卸载" }).click();
  await expect(row).toHaveCount(0);

  // 自己的：清单写错了，说哪个文件、怎么改，什么都不装
  const mine = join(userData, "mine");
  writePlugin(
    mine,
    { "a.md": "x" },
    { id: "nexteda.fake", name: "假的", kind: "pack", permissions: { filesystem: "none", network: "none" } },
  );
  await app.evaluate(({ dialog }, dir) => {
    dialog.showOpenDialog = (async () => ({
      canceled: false,
      filePaths: [dir],
    })) as unknown as typeof dialog.showOpenDialog;
  }, mine);
  await shop.getByRole("button", { name: "选文件夹" }).click();
  await expect(shop.getByRole("alert")).toBeVisible();
  await expect(dialog).toHaveCount(0);
  await shot(page, "shop-refused");
  await app.close();
});

test("经验库插件：在自己的页面上授权、查得到；记下、导出、作废都先问，点了同意才做", async () => {
  const pluginsDir = join(userData, "plugins");
  cpSync(join(PLUGINS, "experience-library"), join(pluginsDir, "experience-library"), { recursive: true });
  const dataDir = join(userData, "data");
  mkdirSync(dataDir);
  const { app, page } = await launch({ NEXTEDA_PLUGINS_DIR: pluginsDir, NEXTEDA_DATA_DIR: dataDir });
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  // 没授权也能打开页面，页面照实说查不了；授权以后自己重新开
  await openProjectMenu(page);
  await plugins(page).getByRole("button", { name: "打开「经验库」" }).click();
  const library = inside(page, "经验库");
  await expect(library.locator("body")).toContainText("插件还没有授权");
  await stage(page).getByRole("button", { name: /授权/ }).click();
  await asks(page).first().getByRole("button", { name: /^同意/ }).click();
  await expect(library.locator("body")).toContainText("经验库还是空的");

  const write = (args: object) =>
    say(page, `工具 nexteda_experience__experience_write ${JSON.stringify(args)}`);
  const card = pane(page).getByRole("region", { name: "插件「本机经验库」请你确认" });
  /** 看内容，点一个按钮，等这一轮收尾 */
  const answer = async (args: object, content: string, button: string, name: string) => {
    await expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
    const before = await resultCount(page);
    await write(args);
    await expect(card).toContainText(content);
    await expect(asks(page)).toHaveCount(1);
    await shot(page, name);
    // 上一张卡刚答完的一小会儿里点「同意」不算（防连点），所以点到卡收走为止
    await expect(async () => {
      await card.getByRole("button", { name: button, exact: true }).click({ timeout: 500 });
      await expect(card).toHaveCount(0, { timeout: 500 });
    }).toPass();
    await expect.poll(() => resultCount(page)).toBeGreaterThan(before);
  };
  const part = (mpn: string) => ({
    action: "record",
    parts: [
      {
        manufacturer: "Sensirion",
        mpn,
        package: "DFN-4",
        conditions: "3.3 V，I2C 100 kHz",
        datasheet: { document: "SHT4x v6.5", pages: "2", pinoutChecked: true, footprintChecked: true },
      },
    ],
  });
  const lastResult = async () => ((await log(page).textContent()) ?? "").split("工具结果：").at(-1) ?? "";
  const store = join(dataDir, "plugin-data", "nexteda_experience");
  const exports = () => {
    const dir = join(store, "exports");
    return existsSync(dir) ? readdirSync(dir) : [];
  };

  await answer(part("SHT41-AD1B-R2"), "SHT41-AD1B-R2", "不同意", "experience-record");
  await tool(page, `工具 nexteda_experience__experience_query {"query":"SHT41"}`);
  expect(await lastResult()).not.toContain("SHT41-AD1B-R2");
  await answer(part("SHT40-AD1B-R2"), "SHT40-AD1B-R2", "同意", "experience-record-2");

  await library.getByRole("searchbox").fill("SHT40");
  await expect(library.locator("body")).toContainText("Sensirion SHT40-AD1B-R2");
  await expect(library.locator("body")).toContainText("手册核对过");
  await shot(page, "experience-page");

  await answer({ action: "export" }, "exports", "不同意", "experience-export");
  expect(exports()).toEqual([]);
  await answer({ action: "export" }, "exports", "同意", "experience-export-2");
  await expect.poll(() => exports().length).toBeGreaterThan(0);

  await answer(
    { action: "revoke", recordIds: [1], reason: "换料了" },
    "SHT40-AD1B-R2",
    "同意",
    "experience-revoke",
  );
  await tool(page, `工具 nexteda_experience__experience_query {"query":"SHT40"}`);
  expect(await lastResult()).not.toContain("SHT40-AD1B-R2");
  await app.close();
});

test("导出交付包：用户在保存对话框选位置，才导出；结果在输入框上方写清文件数和大小", async () => {
  const { app, page } = await launch();
  const target = join(userData, "交付", "p.zip");
  mkdirSync(join(userData, "交付"), { recursive: true });
  // 系统的保存对话框点不到：在主进程里换成直接返回；记下它被问的默认文件名
  await app.evaluate(({ dialog }, out) => {
    const w = globalThis as unknown as { __saveOptions?: unknown };
    dialog.showSaveDialog = (async (...args: unknown[]) => {
      w.__saveOptions = args.at(-1);
      return { canceled: false, filePath: out };
    }) as unknown as typeof dialog.showSaveDialog;
  }, target);
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await projectAction(page, "导出交付包");
  const line = results(page).getByRole("status");
  await expect(line).toContainText("交付包已导出");
  await expect(line).toContainText(/\d+ 个文件/);
  const zip = readFileSync(target);
  expect(zip.subarray(0, 2).toString()).toBe("PK"); // 真的是 zip
  const options = (await app.evaluate(
    () => (globalThis as unknown as { __saveOptions?: { defaultPath?: string } }).__saveOptions,
  )) as {
    defaultPath?: string;
  };
  expect(options.defaultPath).toMatch(/-交付包\.zip$/);
  await shot(page, "export-done");

  // 插件各行的「授权」按钮对齐在行尾，不跟着插件名长短跳
  await openProjectMenu(page);
  const rights = await plugins(page)
    .getByRole("button", { name: "授权" })
    .evaluateAll((els) =>
      els.map((e) =>
        Math.round(
          (e as unknown as { getBoundingClientRect(): { right: number } }).getBoundingClientRect().right,
        ),
      ),
    );
  expect(rights.length).toBeGreaterThan(1);
  expect(new Set(rights).size).toBe(1);

  // 取消保存对话框：什么都不做
  await app.evaluate(({ dialog }) => {
    dialog.showSaveDialog = (async () => ({
      canceled: true,
      filePath: "",
    })) as unknown as typeof dialog.showSaveDialog;
  });
  const before = readFileSync(target);
  await projectAction(page, "导出交付包");
  await page.waitForTimeout(300);
  expect(readFileSync(target).equals(before)).toBe(true);

  // 选了位置但助手进程不在（这里杀掉它）：说出来，不能什么都没发生
  await app.evaluate(({ dialog }, out) => {
    dialog.showSaveDialog = (async () => ({
      canceled: false,
      filePath: out,
    })) as unknown as typeof dialog.showSaveDialog;
  }, target);
  process.kill((await workerPid(app)) as number);
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手已退出");
  await projectAction(page, "导出交付包");
  await expect(results(page).getByRole("alert")).toContainText("助手进程没在运行");
  expect(readFileSync(target).equals(before)).toBe(true);
  await app.close();
});

test("打开工程文件：清单里写了的才列，先说清后果再打开；只能打开列出来的；打不开说原因（真机未验证，系统的打开动作是换掉的）", async () => {
  writeFileSync(join(project, "hardware", "board1", "board1.eprj3"), "x");
  mkdirSync(join(project, ".nexteda", "workcopy", "r1", "hardware"), { recursive: true });
  writeFileSync(join(project, ".nexteda", "workcopy", "r1", "hardware", "copy.eprj3"), "x");
  const { app, page } = await launch();
  const stubOpen = (result: string) =>
    app.evaluate(({ shell }, r) => {
      const w = globalThis as unknown as { __opened?: string[] };
      w.__opened = [];
      shell.openPath = (async (p: string) => {
        w.__opened?.push(p);
        return r;
      }) as unknown as typeof shell.openPath;
    }, result);
  const opened = () => app.evaluate(() => (globalThis as unknown as { __opened?: string[] }).__opened);
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());

  await stubOpen("");
  await projectAction(page, "用嘉立创EDA打开");
  const dlg = page.getByRole("dialog");
  await expect(dlg).toContainText("可见的编辑器窗口");
  await expect(dlg).toContainText("别两边同时改");
  await expect(dlg.getByRole("radio")).toHaveCount(1); // 助手的工作副本不在列表里
  await expect(dlg).toContainText("hardware/board1/board1.eprj3");
  await expect(dlg).not.toContainText("copy.eprj3");
  await shot(page, "open-project-file");
  await dlg.getByRole("button", { name: "打开" }).click();
  await expect(dlg).toHaveCount(0);
  expect(await opened()).toEqual([join(project, "hardware", "board1", "board1.eprj3")]);

  // 系统打不开（没装、没关联）：说原因，对话框留着
  await stubOpen("No application is associated with the specified file");
  await projectAction(page, "用嘉立创EDA打开");
  await dlg.getByRole("button", { name: "打开" }).click();
  await expect(dlg.getByRole("alert")).toContainText("多半是这台电脑上没装嘉立创EDA");
  await dlg.getByRole("button", { name: "取消" }).click();

  // 渲染进程想打开列表以外的文件：主进程不认
  const refused = await page.evaluate(() =>
    (
      globalThis as unknown as {
        nexteda: { project: { openFile(f: string): Promise<{ ok: boolean; reason?: string }> } };
      }
    ).nexteda.project.openFile("../../Windows/system32/calc.exe"),
  );
  expect(refused.ok).toBe(false);
  expect((await opened())?.length).toBe(1);
  await app.close();
});

test("信任按目录记：重开应用项目和信任都还在，宿主直接连上", async () => {
  const first = await launch();
  await andWaitForRestart(first.app, first.page, () =>
    first.page.getByRole("button", { name: "打开项目文件夹" }).click(),
  );
  await trustProject(first.app, first.page);
  await first.app.close();

  const second = await launch();
  await expect(projectButton(second.page)).toContainText("已信任");
  await expect(titleStatus(second.page)).toContainText("项目已连接");
  await second.app.close();
});

test("信任后可以改回只读", async () => {
  const { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await andWaitForRestart(app, page, () => projectAction(page, "改为只读"));
  await expect(projectButton(page)).toContainText("只读");
  await app.close();
});

test("重开应用：上一轮没做完就在恢复的对话下面说为什么、当时说了什么；做完了的不说", async () => {
  let { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  const reopen = async () => {
    await app.close();
    ({ app, page } = await launch());
    await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  };

  await say(page, "你好");
  await expect(log(page)).toContainText("收到：你好。");
  await say(page, "这次会欠费");
  await expect(log(page)).toContainText("余额或额度不足");
  await reopen();
  await expect(log(page)).toContainText("收到：你好。");
  await expect(log(page)).toContainText("上一轮出错了。");
  await expect(log(page)).toContainText("原话是：\n这次会欠费");
  await shot(page, "unfinished-failed");

  await say(page, "慢慢数");
  await expect(log(page)).toContainText("字字");
  await page.getByRole("button", { name: "停止" }).click();
  await expect(log(page)).toContainText("已停止");
  await reopen();
  await expect(log(page)).toContainText("上一轮被你停止了。");
  await expect(log(page)).toContainText("原话是：\n慢慢数");
  await shot(page, "unfinished-stopped");

  await say(page, "好了");
  await expect(log(page)).toContainText("收到：好了。");
  // 字先出来，这一轮随后才结束；太早关掉就真成了没做完
  await expect(page.getByRole("button", { name: "停止" })).toBeHidden();
  await reopen();
  await expect(log(page)).toContainText("收到：好了。");
  await expect(log(page)).not.toContainText("上一轮");
  await app.close();
});

test("重开应用：过去几轮做过的步骤还在，点开看得到参数和结果；没做成的照样写明", async () => {
  await gateway.close();
  gateway = await startGateway((said, done) => {
    if (!said.includes("看看工程")) return undefined;
    if (done === 0) return { say: "先看一眼。", tool: "workspace_status", input: {} };
    if (done === 1) return { tool: "workspace_read_file", input: { path: "hardware/没有.txt" } };
    if (done === 2) return { tool: "workspace_list_files", input: {} };
    return { say: "看完了。" };
  });
  let { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await say(page, "看看工程");
  await expect(log(page)).toContainText("看完了。");
  await expect(stopButton(page)).toHaveCount(0);
  // 用了多久没有存，重开后只说几步
  const shown = async () => ((await log(page).textContent()) ?? "").replace(/用了 .+?，共 3 步/, "做了 3 步");
  const seen = await shown();
  expect(seen).toMatch(/看看工程.*先看一眼。.*做了 3 步.*1 步没做成.*看完了。/s);

  await app.close();
  ({ app, page } = await launch());
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await expect.poll(shown).toBe(seen);
  const folded = log(page).locator("summary").filter({ hasText: "做了 3 步" });
  await expect(log(page).getByText("查看工程状态")).toBeHidden();
  await shot(page, "past-steps");
  await folded.click();
  const read = log(page).locator("summary").filter({ hasText: "读取文件：hardware/没有.txt" });
  await expect(read).toContainText("失败：");
  await read.click();
  await expect(log(page).locator("pre").filter({ hasText: '"path": "hardware/没有.txt"' })).toBeVisible();
  await shot(page, "past-steps-open");
  await app.close();
});

test("粘贴 534 KB 网表：输入框上收成一行、能去掉；发出去只带开头和编号，助手查得到中间的网络；重开还在", async () => {
  const netlist = Array.from({ length: 13_500 }, (_, i) =>
    i === 7_000 ? "U7.14 -> VDD_IO_SENSE" : `R${i}.1 -> N$${i} ; 0402 100nF 16V X7R`,
  ).join("\r\n");
  await gateway.close();
  gateway = await startGateway((said, done) => {
    const id = /saved as (\S+)\. /.exec(said)?.[1];
    if (!said.includes("VDD_IO_SENSE 接在哪")) return { say: "好。" };
    if (id && done === 0) return { tool: "read_tool_output", input: { id, query: "VDD_IO_SENSE" } };
    const results = JSON.stringify(gateway.requests.at(-1)?.body.messages.at(-1));
    return { say: results.includes("U7.14 -> VDD_IO_SENSE") ? "接在 U7 的 14 脚。" : "没查到。" };
  });
  let { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  // 不碰这台电脑的剪贴板：把粘贴事件直接发给输入框。回的是「有没有被收成一行」
  const paste = (text: string) =>
    field.evaluate((el, pasted) => {
      const { DataTransfer, ClipboardEvent } = globalThis as unknown as {
        DataTransfer: new () => { setData(type: string, text: string): void };
        ClipboardEvent: new (type: string, init: object) => object;
      };
      const clipboardData = new DataTransfer();
      clipboardData.setData("text/plain", pasted);
      const event = new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true });
      return !(el as unknown as { dispatchEvent(event: object): boolean }).dispatchEvent(event);
    }, text);
  const chips = pane(page).getByRole("button", { name: "去掉粘贴的内容" });
  expect(await paste("R1.1 -> GND")).toBe(false);
  await expect(chips).toHaveCount(0);

  // 选中的字照样被换掉，按撤销能找回来
  await field.fill("写了一半");
  await field.selectText();
  expect(await paste("短一点的\n".repeat(600))).toBe(true);
  await expect(field).toHaveValue("");
  await field.press("Control+z");
  await expect(field).toHaveValue("写了一半");
  await chips.click();
  await expect(chips).toHaveCount(0);

  await field.fill("VDD_IO_SENSE 接在哪");
  expect(await paste("短一点的\n".repeat(600))).toBe(true);
  expect(await paste(netlist)).toBe(true);
  await expect(chips).toHaveCount(2);
  await expect(field).toHaveValue("VDD_IO_SENSE 接在哪");
  const size = `粘贴的内容（${(netlist.length - 13_499).toLocaleString("zh-CN")} 字、13,500 行）`;
  await expect(pane(page).getByRole("status", { name: "带上的粘贴内容" })).toContainText(size);
  await shot(page, "paste");
  await chips.first().click();
  await expect(chips).toHaveCount(1);
  await expect(field).toBeFocused();
  await field.press("Enter");
  await expect(log(page)).toContainText("接在 U7 的 14 脚。");
  await expect(chips).toHaveCount(0);
  await expect(stopButton(page)).toHaveCount(0);

  const messages = () => JSON.stringify(gateway.requests.at(-1)?.body.messages);
  expect(messages().length).toBeLessThan(6_000);
  await say(page, "再说一句");
  await expect(log(page)).toContainText("好。");
  await expect(stopButton(page)).toHaveCount(0);
  expect(messages()).toContain("再说一句");
  expect(messages().length).toBeLessThan(6_000);

  const pasted = stepLine(page, size);
  const bubble = log(page)
    .locator("div")
    .filter({ hasText: /^VDD_IO_SENSE 接在哪粘贴的内容/ })
    .last();
  expect((await bubble.boundingBox())?.height).toBeLessThan(120);
  await pasted.click();
  await expect(bubble.locator("pre")).toContainText("R0.1 -> N$0 ;");
  await expect(bubble).toContainText("只显示开头 32,000 字。");
  await shot(page, "paste-sent");

  await app.close();
  ({ app, page } = await launch());
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await expect(stepLine(page, size)).toBeVisible();
  await expect(log(page)).not.toContainText("pasted_text");
  await stepLine(page, size).click();
  await expect(log(page).locator("pre")).toContainText("R0.1 -> N$0 ;");
  await expect(log(page)).toContainText("只显示开头 1,200 字。");
  await app.close();
});

test("只读项目里的长结果：存在应用的数据目录，助手读得回来，项目里一个文件都不写", async () => {
  const notes = Array.from({ length: 2_000 }, (_, i) => (i === 900 ? "U7 的使能脚悬空" : `第 ${i} 行记录`));
  writeFileSync(join(project, "notes.md"), notes.join("\n"));
  const before = readdirSync(project, { recursive: true });
  await gateway.close();
  gateway = await startGateway((said, done) => {
    if (!said.includes("U7 怎么了")) return undefined;
    if (done === 0) return { tool: "workspace_read_file", input: { path: "notes.md" } };
    const results = JSON.stringify(gateway.requests.at(-1)?.body.messages.at(-1));
    const id = /tool_output_spilled.*? id: (\S+?)\\n/.exec(results)?.[1];
    if (done === 1 && id) return { tool: "read_tool_output", input: { id, query: "使能脚" } };
    return { say: results.includes("U7 的使能脚悬空") ? "使能脚悬空了。" : "没查到。" };
  });
  const { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await expect(projectButton(page)).toContainText("只读");
  await say(page, "U7 怎么了");
  await expect(log(page)).toContainText("使能脚悬空了。");
  expect(readdirSync(project, { recursive: true })).toEqual(before);
  const kept = readdirSync(join(process.env.NEXTEDA_DATA_DIR as string, "cache", "tool-outputs"));
  expect(kept.length).toBeGreaterThan(0);
  await app.close();
});

test("整理过历史的对话：刷新窗口和重开应用看到的和进行中一样，交接单不出现", async () => {
  // 上下文上限填得很小（4096 token），一句长话就整理一次
  writeFileSync(
    join(userData, "settings.json"),
    JSON.stringify({
      lead: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium", contextWindow: 4096 },
    }),
  );
  let { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  const line = () => log(page).getByText("更早的对话已整理成要点，原话都还在上面");
  const idle = () => expect(page.getByRole("button", { name: "停止" })).toHaveCount(0);
  const talk = async (...messages: string[]) => {
    for (const message of messages) {
      await say(page, message);
      await expect(log(page)).toContainText(`收到：${message.slice(0, 20)}`);
      await idle();
    }
  };
  const long = `散热怎么做：${"铺铜要连续，过孔要够。".repeat(500)}`;
  const reload = async () => {
    await page.reload();
    await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  };
  const shown = async () => (await log(page).textContent()) ?? "";
  const check = async (when: string, seen: string) => {
    await expect(line(), when).toHaveCount(1);
    await expect.poll(shown, { message: when }).toBe(seen);
    await expect(log(page), when).not.toContainText("NextEDA handoff");
  };

  // 只读项目不写会话文件：刷新窗口也不能丢
  await talk("第一句", "第二句", long);
  await expect(line()).toHaveCount(1);
  const readonly = await shown();
  await reload();
  await check("只读项目刷新窗口", readonly);

  await trustProject(app, page);
  // 只读时说的话没存；刷新掉窗口里还留着的那一段
  await reload();
  await expect(line()).toHaveCount(0);
  await talk("第一句", "第二句", long);
  await expect(line()).toHaveCount(1);
  const seen = await shown();
  await shot(page, "folded-live");
  await reload();
  await check("刷新窗口", seen);
  await app.close();
  ({ app, page } = await launch());
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await check("重开应用", seen);
  await shot(page, "folded-reopened");
  await line().scrollIntoViewIfNeeded();
  await shot(page, "folded-line");

  // 一步回复都没有的那句话没进对话：刷新后只在下面那句运行记录里出现一次
  await say(page, "这次会欠费");
  await expect(log(page)).toContainText("余额或额度不足");
  await reload();
  await expect(log(page)).toContainText("原话是：\n这次会欠费");
  expect((await shown()).split("这次会欠费")).toHaveLength(2);
  await app.close();
});

/** 把系统的选文件夹对话框换成返回指定目录，并记下弹过几次 */
const pickFolder = (app: ElectronApplication, dir: string) =>
  app.evaluate(({ dialog }, picked) => {
    const g = globalThis as unknown as { __picks?: number };
    g.__picks ??= 0;
    dialog.showOpenDialog = (async () => {
      g.__picks = (g.__picks ?? 0) + 1;
      return { canceled: false, filePaths: [picked] };
    }) as unknown as typeof dialog.showOpenDialog;
  }, dir);
const picks = (app: ElectronApplication) =>
  app.evaluate(() => (globalThis as unknown as { __picks?: number }).__picks ?? 0);
const stopButton = (page: Page) => page.getByRole("button", { name: "停止" });

test("有一轮在跑时换项目先问：先不换，这一轮照常做完；停下并换，旧项目的对话写着被你停止了；没在跑就不问", async () => {
  const other = mkdtempSync(join(tmpdir(), "nexteda-hostother-"));
  try {
    const { app, page } = await launch();
    await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
    await trustProject(app, page);
    await say(page, "你好");
    await expect(log(page)).toContainText("收到：你好。");
    await expect(stopButton(page)).toHaveCount(0);
    await pickFolder(app, other);

    await say(page, "慢慢数");
    await expect(log(page)).toContainText("字字");
    const ask = page.getByRole("dialog", { name: "停下正在做的事，换项目吗？" });
    const keep = ask.getByRole("button", { name: "先不换" });
    await projectAction(page, "换一个项目文件夹");
    await expect(ask).toContainText("刚说的这句话还没存进对话，要重新说。");
    await expect(keep).toBeFocused();
    await shot(page, "stop-switch");
    await page.setViewportSize({ width: 1024, height: 640 });
    await shot(page, "stop-switch-narrow");
    await page.keyboard.press("Escape");
    await expect(ask).toBeHidden();
    // 焦点回到点开菜单的那个按钮
    await expect(projectButton(page)).toBeFocused();
    await projectAction(page, "换一个项目文件夹");
    await keep.click();
    await expect(ask).toBeHidden();
    expect(await picks(app)).toBe(0); // 系统的选文件夹框没弹过
    await expect(stopButton(page)).toHaveCount(1);
    await expect(stopButton(page)).toHaveCount(0, { timeout: 40_000 });
    await expect(log(page)).not.toContainText("已停止");
    expect(gateway.aborted()).toBe(0);

    await say(page, "再慢慢数");
    await expect(stopButton(page)).toHaveCount(1);
    await projectAction(page, "换一个项目文件夹");
    await andWaitForRestart(app, page, () => ask.getByRole("button", { name: "停下并换项目" }).click());
    await expect(projectButton(page)).toContainText("nexteda-hostother-");
    expect(await picks(app)).toBe(1);
    await expect.poll(() => gateway.aborted()).toBe(1);

    // 没有一轮在跑：换回去、改只读、关掉，都不问
    await pickFolder(app, project);
    await andWaitForRestart(app, page, () => projectAction(page, "换一个项目文件夹"));
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await expect(log(page)).toContainText("上一轮被你停止了。");
    await expect(log(page)).toContainText("原话是：\n再慢慢数");
    await andWaitForRestart(app, page, () => projectAction(page, "改为只读"));
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await andWaitForRestart(app, page, () => projectAction(page, "关闭这个项目（文件保留）"));
    await expect(page.getByRole("dialog")).toHaveCount(0);
    await app.close();
  } finally {
    for (const app of apps) await app.close().catch(() => {});
    await rm(other, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
});
test("有一轮在跑时关窗口、退出先问：先不关，这一轮接着跑；停下并关掉，重开看得到被你停止了；没在跑就直接关", async () => {
  const { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);
  await say(page, "你好");
  await expect(log(page)).toContainText("收到：你好。");
  await expect(stopButton(page)).toHaveCount(0);

  await say(page, "慢慢数");
  await expect(log(page)).toContainText("字字");
  const ask = page.getByRole("dialog", { name: "停下正在做的事，关掉窗口吗？" });
  // 和点右上角的叉一样走窗口的 close
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.close());
  await expect(ask.getByRole("button", { name: "先不关" })).toBeFocused();
  await shot(page, "stop-quit");
  await page.keyboard.press("Escape");
  // 收掉了才算：刚按下的那一瞬间再关，问的还是上一个框
  await expect(page.locator("dialog")).toHaveCount(0);
  // 退出应用（macOS 的 Cmd+Q）：一样先问，助手没有先被停掉
  await app.evaluate(({ app: a }) => a.quit());
  await ask.getByRole("button", { name: "先不关" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await expect(stopButton(page)).toHaveCount(1);
  expect(gateway.aborted()).toBe(0);

  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.close());
  const gone = app.waitForEvent("close");
  await ask.getByRole("button", { name: "停下并关掉" }).click();
  await gone;
  expect(gateway.aborted()).toBe(1);

  const again = await launch();
  await expect(log(again.page)).toContainText("上一轮被你停止了。");
  const closed = again.app.waitForEvent("close");
  await again.app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.close());
  await closed;
});

test("有一轮在跑时保存设置先问：先不改，填的还在、这一轮接着跑；停下并保存才换进程", async () => {
  const { app, page } = await launch();
  await say(page, "慢慢数");
  await expect(log(page)).toContainText("字字");
  await page.getByRole("button", { name: "模型与密钥" }).click();
  const settings = page.getByRole("dialog", { name: "模型与密钥" });
  const model = settings.getByRole("textbox", { name: "主要模型名" });
  await model.fill("claude-typed-by-user");
  const save = settings.getByRole("button", { name: "保存" });
  await save.click();
  const ask = page.getByRole("dialog", { name: "停下正在做的事，保存设置吗？" });
  await expect(ask).toContainText("这段对话没有保存，停下后就丢了。");
  await expect(ask.getByRole("button", { name: "先不改" })).toBeFocused();
  await shot(page, "stop-settings");
  const pid = await workerPid(app);
  await ask.getByRole("button", { name: "先不改" }).click();
  await expect(ask).toBeHidden();
  await expect(model).toHaveValue("claude-typed-by-user");
  await expect(save).toBeFocused();
  expect(await workerPid(app)).toBe(pid);
  expect(gateway.aborted()).toBe(0);

  await save.click();
  await andWaitForRestart(app, page, () => ask.getByRole("button", { name: "停下并保存" }).click());
  await expect(settings).toBeHidden();
  await expect(ask).toBeHidden();
  await expect(log(page)).toContainText("已停止");
  await expect.poll(() => gateway.aborted()).toBe(1);
  await app.close();
});

test("决定卡开着也算在做事：改为只读要先问，确认后卡片失效、没有写", async () => {
  const { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());

  // 信任也会换进程：有一轮在跑就再问一次，先不信任时信任框还在
  await say(page, "慢慢数");
  await expect(log(page)).toContainText("字字");
  await projectAction(page, "信任此项目");
  const trust = page.getByRole("dialog", { name: /^信任「/ });
  await trust.getByRole("button", { name: "信任" }).click();
  await page.getByRole("button", { name: "先不信任" }).click();
  await expect(trust).toBeVisible();
  await expect(trust.getByRole("button", { name: "信任" })).toBeFocused();
  await trust.getByRole("button", { name: "取消" }).click();
  await expect(projectButton(page)).toContainText("只读");
  await expect(projectButton(page)).toBeFocused();
  await stopButton(page).click();
  await expect(stopButton(page)).toHaveCount(0);

  await trustProject(app, page);
  await tool(page, `工具 workspace_create_workcopy {"runId":"r3","scope":"hardware/board1"}`);
  writeFileSync(join(project, ".nexteda", "workcopy", "r3", "hardware", "board1", "board.txt"), "rev7\n");
  await say(page, `工具 workspace_promote_workcopy {"runId":"r3","expectedEpoch":1}`);
  await expect(asks(page)).toHaveCount(1);
  await projectAction(page, "改为只读");
  const ask = page.getByRole("dialog", { name: "停下正在做的事，改为只读吗？" });
  await expect(ask).toContainText("重新信任这个项目后，说「继续」可以接着做。");
  await shot(page, "stop-readonly-card");
  await andWaitForRestart(app, page, () => ask.getByRole("button", { name: "停下并改为只读" }).click());
  await expect(projectButton(page)).toContainText("只读");
  await expect(asks(page)).toHaveCount(0);
  expect(readFileSync(join(project, "hardware", "board1", "board.txt"), "utf8")).toBe("rev1\n");
  await app.close();
});

test("换到没聊过的项目：上一个项目的对话不留在屏幕上；换回去还在", async () => {
  const other = mkdtempSync(join(tmpdir(), "nexteda-hostother-"));
  try {
    const { app, page } = await launch();
    await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
    await trustProject(app, page);
    await say(page, "这块板子用 3V3");
    await expect(log(page)).toContainText("收到：这块板子用 3V3");
    await expect(stopButton(page)).toHaveCount(0);

    await pickFolder(app, other);
    await andWaitForRestart(app, page, () => projectAction(page, "换一个项目文件夹"));
    await expect(projectButton(page)).toContainText("nexteda-hostother-");
    await expect(page.getByText("这块板子用 3V3")).toHaveCount(0);

    // 只读项目不存对话：信任后换了进程，说清楚助手不记得了
    await say(page, "只读时说的");
    await expect(log(page)).toContainText("收到：只读时说的");
    await expect(stopButton(page)).toHaveCount(0);
    await trustProject(app, page);
    await expect(log(page)).toContainText("上面的对话没有保存，它已经不记得");
    await shot(page, "forgotten");

    await pickFolder(app, project);
    await andWaitForRestart(app, page, () => projectAction(page, "换一个项目文件夹"));
    await expect(log(page)).toContainText("收到：这块板子用 3V3");
    await app.close();
  } finally {
    for (const app of apps) await app.close().catch(() => {});
    await rm(other, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  }
});

test("一轮正在跑时刷新窗口：那句话、做过的步骤和「在跑」都还在，发不出新的；做完了接着聊", async () => {
  await gateway.close();
  gateway = await startGateway((said, done) => {
    if (!said.includes("慢活")) return undefined;
    if (done === 0) return { say: "先看一眼。", tool: "workspace_status", input: {} };
    // 跑得够久，刷新一定落在它跑着的时候
    if (done === 1)
      return { tool: "exec_project_command", input: { command: 'node -e "setTimeout(()=>{},12000)"' } };
    return { say: "慢活做完了。" };
  });
  const { app, page } = await launch();
  await andWaitForRestart(app, page, () => page.getByRole("button", { name: "打开项目文件夹" }).click());
  await trustProject(app, page);

  await say(page, "做一件慢活");
  const stop = page.getByRole("button", { name: "停止" });
  // 第二步在跑，还没有结果
  await expect(log(page)).toContainText("运行命令");
  const before = await log(page).textContent();

  await page.reload();
  await expect(pane(page).getByRole("status", { name: "助手状态" })).toHaveText("助手就绪");
  await expect.poll(() => log(page).textContent()).toBe(before);
  await expect(log(page)).toContainText("做一件慢活");
  await expect(log(page)).toContainText("先看一眼。");
  await expect(stop).toBeEnabled();
  await expect(page.getByRole("button", { name: "发送" })).toHaveCount(0);
  const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
  await field.fill("插一句");
  await field.press("Enter");
  await expect(field).toHaveValue("插一句");

  // 刷新过的窗口接着收：那一步的结果对得上，这一轮正常结束
  await expect(log(page)).toContainText("慢活做完了。", { timeout: 30_000 });
  await expect(stop).toHaveCount(0);
  // 跨过刷新的那一步按它开跑时算，不从刷新时算
  await expect(log(page)).toContainText(/用了 (1[2-9]|[2-5]\d) 秒，共 2 步/);
  await say(page, "下一句");
  await expect(log(page)).toContainText("收到：下一句。");
  await app.close();
});
