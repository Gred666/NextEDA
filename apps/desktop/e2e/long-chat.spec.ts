import { mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { _electron as electron, expect, test } from "@playwright/test";
import { frames } from "./frames";
import { startGateway } from "./gateway";

// 对话很长时滚动和打字不卡。只在量性能时跑：NEXTEDA_PERF=1，单独跑。
const TURNS = 300;
// 上限（毫秒）的依据见 docs/VERIFICATION.md：屏幕外实测最差值的约两倍
const LIMIT = { open: 8000, p50: 20, p95: 40, freeze: 300 };

const reply = (i: number) =>
  `第 ${i} 轮看完了：输入端的电容离芯片太远，建议挪近。\n\n- C${i}：10 µF，0603\n- R${i}：100 kΩ，0402\n\n| 位号 | 现在 | 建议 |\n|---|---|---|\n| U1 | 3.3 V | 保持 |\n\n其余没有发现问题。`;

test(`对话有 ${TURNS} 轮时：打开、滚动、打字和出字都不卡`, async () => {
  test.skip(!process.env.NEXTEDA_PERF, "量性能时设 NEXTEDA_PERF=1");
  test.setTimeout(240_000);
  const gateway = await startGateway();
  const userData = mkdtempSync(join(tmpdir(), "nexteda-long-ud-"));
  const project = mkdtempSync(join(tmpdir(), "nexteda-long-proj-"));
  const lines: string[] = [];
  const message = (role: "user" | "assistant", text: string) =>
    lines.push(
      JSON.stringify({
        seq: lines.length + 1,
        ts: new Date(0).toISOString(),
        kind: "message",
        message: {
          role,
          blocks: [{ type: "text", text }],
          ...(role === "assistant" ? { origin: "anthropic/claude-sonnet-5-6" } : {}),
        },
      }),
    );
  for (let i = 0; i < TURNS; i++) {
    message("user", `第 ${i} 轮：帮我看看电源部分`);
    message("assistant", reply(i));
  }
  mkdirSync(join(project, ".nexteda", "sessions"), { recursive: true });
  writeFileSync(join(project, ".nexteda", "sessions", "desktop.jsonl"), `${lines.join("\n")}\n`);

  const start = Date.now();
  const app = await electron.launch({
    args: [".", `--user-data-dir=${userData}`, "--force-device-scale-factor=1"],
    cwd: join(__dirname, ".."),
    env: {
      ...process.env,
      NEXTEDA_PROJECT_DIR: project,
      NEXTEDA_TRUST: "1",
      ANTHROPIC_API_KEY: "sk-ant-e2e-long-0123456789",
      NEXTEDA_USE_ENV_KEYS: "1",
      NEXTEDA_BASE_URL: gateway.url,
    } as Record<string, string>,
  });
  try {
    const page = await app.firstWindow();
    const log = page.getByRole("log");
    await expect(log).toContainText(`第 ${TURNS - 1} 轮看完了`, { timeout: 60_000 });
    const opened = Date.now() - start;
    console.log(`打开 ${TURNS} 轮对话 ${opened} ms`);
    expect.soft(opened, "打开到看见最后一轮").toBeLessThan(LIMIT.open);
    const field = page.getByRole("textbox", { name: "给 NextEDA 的话" });
    await expect(field).toBeVisible();

    const measure = async (what: string, act: () => Promise<unknown>) => {
      const f = await frames(page, act);
      console.log(what, f);
      expect.soft(f.p50, `${what} p50`).toBeLessThan(LIMIT.p50);
      expect.soft(f.p95, `${what} p95`).toBeLessThan(LIMIT.p95);
      expect.soft(f.max, `${what} 最长一帧`).toBeLessThan(LIMIT.freeze);
    };
    const box = (await log.boundingBox()) as { x: number; width: number };
    await page.mouse.move(box.x + box.width / 2, 300);
    await measure("滚动", async () => {
      for (const dy of [-1200, -1200, -1200, -1200, -1200, 1200, 1200, -4000, 4000, 1200]) {
        await page.mouse.wheel(0, dy);
        await page.waitForTimeout(150);
      }
    });
    await measure("打字", async () => {
      await field.click();
      await field.pressSequentially("帮我再核对一遍输入端的电容和反馈电阻，看看有没有漏掉的", { delay: 30 });
    });
    await field.fill("慢慢说");
    await expect(page.getByRole("button", { name: "发送" })).toBeEnabled();
    await field.press("Enter");
    await measure("出字", () => page.waitForTimeout(3000));
    await page.getByRole("button", { name: "停止" }).click();
  } finally {
    await app.close();
    await gateway.close();
    await rm(userData, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
    await rm(project, { recursive: true, force: true });
  }
});
