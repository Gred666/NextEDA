import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { type ElectronApplication, _electron as electron, expect, type Page, test } from "@playwright/test";

// 核验页向核心查询的真实路径：渲染层 → 预加载 → 主进程的核心连接 → 核心。
// 真核心要先 `cargo build -p nexteda-core`（仓库根目录下 target/debug）
const ROOT = join(__dirname, "../../..");
const REAL_CORE = join(
  ROOT,
  "target/debug",
  process.platform === "win32" ? "nexteda-core.exe" : "nexteda-core",
);

const errors: string[] = [];
let app: ElectronApplication | undefined;

async function launch(core: string | null): Promise<Page> {
  app = await electron.launch({
    args: core === null ? ["."] : [".", `--core=${core}`],
    cwd: join(__dirname, ".."),
  });
  const page = await app.firstWindow();
  errors.length = 0;
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
  return page;
}

test.afterEach(async () => {
  expect(errors).toEqual([]);
  await app?.close();
  app = undefined;
});

const panel = (page: Page) => page.getByRole("region", { name: "核验结果" });
const openVerification = (page: Page) => page.getByRole("button", { name: "核验" }).click();

/** 正在运行的真核心进程数：核心应该随窗口关闭退出 */
function coreProcesses(): number {
  const out = execFileSync("tasklist", ["/FI", "IMAGENAME eq nexteda-core.exe", "/NH", "/FO", "CSV"], {
    encoding: "utf8",
  });
  return out.split("\n").filter((line) => line.includes("nexteda-core.exe")).length;
}

test("真核心：没有工程时显示没有工程，不是空白也不是通过；关窗后核心退出", async () => {
  test.skip(process.platform !== "win32", "按进程名数核心进程用 tasklist");
  expect(existsSync(REAL_CORE), `先在仓库根目录 cargo build -p nexteda-core：${REAL_CORE}`).toBe(true);
  const before = coreProcesses();
  const page = await launch(REAL_CORE);

  await openVerification(page);
  await expect(panel(page).getByText("还没有工程，没法核验")).toBeVisible();
  await expect(panel(page)).toContainText("核心这条连接上没有绑定工程");
  await expect(panel(page)).not.toContainText(/可以定稿|通过/);
  // 查询用的是同一条连接：核验页只拉起了一个核心进程，重新查询不再多拉
  await expect.poll(coreProcesses).toBe(before + 1);
  await panel(page).getByRole("button", { name: "重新查询" }).click();
  await expect(panel(page).getByText("还没有工程，没法核验")).toBeVisible();
  expect(coreProcesses()).toBe(before + 1);

  await app?.close();
  app = undefined;
  await expect.poll(coreProcesses, { timeout: 5_000 }).toBe(before);
});

test("旧的 mock 核心不认识核验查询：显示功能未接入，不是通过", async () => {
  const page = await launch("mock");
  await openVerification(page);
  await expect(panel(page).getByText("核验功能未接入")).toBeVisible();
  await expect(panel(page)).not.toContainText(/可以定稿|通过/);
});

test("没指定核心：显示没连上核心和原因", async () => {
  const page = await launch(null);
  await openVerification(page);
  await expect(panel(page).getByText("没连上核心")).toBeVisible();
  await expect(panel(page)).toContainText("没有指定核心");
});
