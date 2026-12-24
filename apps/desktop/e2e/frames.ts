import type { Page } from "@playwright/test";

/** 量一段操作期间每一帧隔了多久（真窗口里的 rAF），返回中位、95%、最长（毫秒） */
export async function frames(page: Page, act: () => Promise<unknown>) {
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
