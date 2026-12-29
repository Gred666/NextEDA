import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BoardFeed, type BoardHost, type BoardMessage, boardOptions, STATE_RESOURCE_URI } from "./board";

/** 假宿主：状态、证据、插件可以随时改；记下每个工具被调了几次 */
function fakeHost() {
  const calls: string[] = [];
  const world = {
    status: {
      mode: "managed",
      handoverMode: "host_controlled",
      approvalEpoch: 1,
      docsPresent: ["project.md"],
      fileCount: 2,
      projectDigest: "d1",
      staleEvidenceCount: 0,
    },
    evidence: [
      {
        id: 1,
        subject: "上拉电阻",
        verdict: "pass",
        source: "tool",
        reference: "c1",
        stale: false,
        staleReasons: [],
      },
    ] as unknown[],
    plugins: [
      {
        id: "p1",
        name: "插件一",
        version: "0.1.0",
        kind: "process",
        signature: { status: "unsigned-local" },
      },
    ],
    failStatus: false,
    delayMs: 0,
  };
  const host: BoardHost & { subscribed: string[]; subscribeFails: boolean } = {
    subscribed: [],
    subscribeFails: false,
    async subscribeResource(uri) {
      if (host.subscribeFails) throw new Error("refused");
      host.subscribed.push(uri);
    },
    async callTool(name) {
      calls.push(name);
      if (world.delayMs) await new Promise((r) => setTimeout(r, world.delayMs));
      if (name === "workspace_status") {
        return world.failStatus
          ? { isError: true, text: "host busy" }
          : { isError: false, text: "", structuredContent: { ...world.status } };
      }
      if (name === "workspace_list_evidence")
        return { isError: false, text: JSON.stringify({ evidence: world.evidence }) };
      if (name === "plugins_list")
        return { isError: false, text: JSON.stringify({ plugins: world.plugins }) };
      return { isError: true, text: "unknown" };
    },
  };
  return { host, world, calls };
}

let clock = 1_000_000;
beforeEach(() => {
  vi.useFakeTimers();
  clock = 1_000_000;
});
afterEach(() => vi.useRealTimers());

const make = (extra: Partial<ConstructorParameters<typeof BoardFeed>[2]> = {}) => {
  const f = fakeHost();
  const out: BoardMessage[] = [];
  const feed = new BoardFeed(f.host, (m) => out.push(m), { now: () => clock, ...extra });
  return { ...f, out, feed };
};

describe("BoardFeed", () => {
  it("订阅状态资源，第一份数据带状态、证据、插件", async () => {
    const { feed, host, out } = make();
    await feed.start();
    feed.stop();
    expect(host.subscribed).toEqual([STATE_RESOURCE_URI]);
    expect(out).toHaveLength(1);
    expect(out[0]?.snapshot).toEqual({
      at: 1_000_000,
      status: {
        mode: "managed",
        handoverMode: "host_controlled",
        approvalEpoch: 1,
        docsPresent: ["project.md"],
        fileCount: 2,
        staleEvidenceCount: 0,
      },
      evidence: [
        {
          id: 1,
          subject: "上拉电阻",
          verdict: "pass",
          source: "tool",
          reference: "c1",
          stale: false,
          staleReasons: [],
        },
      ],
      plugins: [{ id: "p1", name: "插件一", version: "0.1.0", kind: "process", signature: "unsigned-local" }],
    });
  });

  it("订阅被拒不影响核对", async () => {
    const { feed, host, out } = make();
    host.subscribeFails = true;
    await feed.start();
    feed.stop();
    expect(out).toHaveLength(1);
  });

  it("低频核对：状态没变只调一次状态，不重复取证据；手改文件后摘要变了才推新的并标失效", async () => {
    const { feed, world, calls, out } = make();
    await feed.start();
    feed.setActive(true);
    await vi.advanceTimersByTimeAsync(5000);
    expect(calls.filter((c) => c === "workspace_status")).toHaveLength(3); // 开头 1 次、setActive 1 次、核对 1 次
    expect(calls.filter((c) => c === "workspace_list_evidence")).toHaveLength(1);
    expect(out).toHaveLength(1);

    world.status = { ...world.status, projectDigest: "d2", staleEvidenceCount: 1 };
    world.evidence = [
      {
        ...(world.evidence[0] as object),
        stale: true,
        staleReasons: ["bound file modified: hardware/b/board.txt"],
      },
    ];
    await vi.advanceTimersByTimeAsync(5000);
    feed.stop();
    expect(out).toHaveLength(2);
    expect(out[1]?.snapshot?.status.staleEvidenceCount).toBe(1);
    expect(out[1]?.snapshot?.evidence[0]).toMatchObject({
      stale: true,
      staleReasons: ["bound file modified: hardware/b/board.txt"],
    });
    expect(calls.filter((c) => c === "plugins_list")).toHaveLength(1); // 插件只取一次
  });

  it("独立进程插件的授权状态：工具在宿主列表里才算授权；知识包不判断；列表取不到不下结论", async () => {
    const { feed, host, world, out } = make();
    world.plugins = [
      {
        id: "nexteda.eda-jlceda",
        name: "嘉立创",
        version: "0.1.0",
        kind: "process",
        signature: { status: "unsigned-local" },
      },
      {
        id: "nexteda.pack-x",
        name: "包",
        version: "0.1.0",
        kind: "pack",
        signature: { status: "unsigned-local" },
      },
      {
        id: "other",
        name: "别的",
        version: "0.1.0",
        kind: "process",
        signature: { status: "unsigned-local" },
      },
    ];
    let tools: { name: string }[] | undefined = [
      { name: "workspace_status" },
      { name: "nexteda_eda_jlceda__jlceda_probe" },
    ];
    host.listTools = async () => {
      if (!tools) throw new Error("busy");
      return tools;
    };
    await feed.start();
    const plugins = out[0]?.snapshot?.plugins ?? [];
    expect(plugins.map((p) => [p.id, p.authorized])).toEqual([
      ["nexteda.eda-jlceda", true],
      ["nexteda.pack-x", undefined],
      ["other", false],
    ]);

    // 授权状态变了：reloadPlugins 立刻重取，不等下一次核对
    tools = [{ name: "workspace_status" }];
    feed.reloadPlugins();
    await vi.advanceTimersByTimeAsync(10);
    expect(out.at(-1)?.snapshot?.plugins.find((p) => p.id === "nexteda.eda-jlceda")?.authorized).toBe(false);

    // 取不到工具列表：不说「没授权」，字段留空
    tools = undefined;
    feed.reloadPlugins();
    await vi.advanceTimersByTimeAsync(10);
    expect(out.at(-1)?.snapshot?.plugins.every((p) => p.authorized === undefined)).toBe(true);
    feed.stop();
  });

  it("没有窗口在看就不核对；有窗口接上马上取一次", async () => {
    const { feed, calls, world } = make();
    await feed.start();
    const before = calls.length;
    await vi.advanceTimersByTimeAsync(30_000);
    expect(calls.length).toBe(before);
    world.status = { ...world.status, projectDigest: "d9" };
    feed.setActive(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(calls.length).toBeGreaterThan(before);
    feed.stop();
  });

  it("调用慢就放慢：间隔至少是上一次耗时的 20 倍", async () => {
    const { feed, world, calls } = make({ minIntervalMs: 1000, now: Date.now });
    world.delayMs = 500;
    const started = feed.start();
    await vi.advanceTimersByTimeAsync(1600); // 第一次要调状态、证据、插件三个工具，各 500 ms
    await started;
    feed.setActive(true);
    await vi.advanceTimersByTimeAsync(600); // 状态没变，只调一次状态
    const statusCalls = () => calls.filter((c) => c === "workspace_status").length;
    const settled = statusCalls();
    await vi.advanceTimersByTimeAsync(8000); // 500 ms × 20 = 10 s：这之前不再核对
    expect(statusCalls()).toBe(settled);
    await vi.advanceTimersByTimeAsync(3000);
    feed.stop();
    expect(statusCalls()).toBe(settled + 1);
  });

  it("宿主推送：马上取，同时到的多次推送合成一次追加，不并发", async () => {
    const { feed, world, calls, out } = make();
    await feed.start();
    world.delayMs = 50;
    world.status = { ...world.status, approvalEpoch: 2, projectDigest: "d3" };
    const before = calls.filter((c) => c === "workspace_status").length;
    feed.notifyUpdated();
    feed.notifyUpdated();
    feed.notifyUpdated();
    await vi.advanceTimersByTimeAsync(500);
    feed.stop();
    expect(calls.filter((c) => c === "workspace_status").length - before).toBe(2); // 一次在跑，一次追加
    expect(out.at(-1)?.snapshot?.status.approvalEpoch).toBe(2);
  });

  it("宿主推送时连证据一起重取：记证据不改状态摘要，光看状态发现不了", async () => {
    const { feed, world, calls, out } = make();
    await feed.start();
    world.evidence = [
      ...world.evidence,
      {
        id: 2,
        subject: "新记的",
        verdict: "pass",
        source: "tool",
        reference: "",
        stale: false,
        staleReasons: [],
      },
    ];
    await feed.refresh(); // 核对：状态没变，看不出来
    expect(out).toHaveLength(1);
    feed.notifyUpdated(); // 推送：连证据重取
    await feed.refresh();
    feed.stop();
    expect(out).toHaveLength(2);
    expect(out[1]?.snapshot?.evidence.map((e) => e.id)).toEqual([1, 2]);
    expect(calls.filter((c) => c === "workspace_list_evidence")).toHaveLength(2);
  });

  it("连续取不到才报错，带着上一份数据；恢复后清掉错误", async () => {
    const { feed, world, out } = make({ failuresBeforeError: 3 });
    await feed.start();
    world.failStatus = true;
    await feed.refresh();
    await feed.refresh();
    expect(out).toHaveLength(1); // 两次失败还不报
    await feed.refresh();
    expect(out.at(-1)?.error).toBe("host busy");
    expect(out.at(-1)?.snapshot).not.toBeNull();
    const errors = out.filter((m) => m.error).length;
    await feed.refresh();
    expect(out.filter((m) => m.error)).toHaveLength(errors); // 不重复报
    world.failStatus = false;
    await feed.refresh();
    feed.stop();
    expect(out.at(-1)?.error).toBeUndefined();
    expect(out.at(-1)?.snapshot).not.toBeNull();
  });

  it("宿主返回的字段类型不对时按空处理，不抛错", async () => {
    const { feed, world, out } = make();
    world.status = {
      ...world.status,
      fileCount: "many" as unknown as number,
      docsPresent: "x" as unknown as string[],
    };
    world.evidence = [{ id: "z", subject: 5, stale: "yes" }];
    await feed.start();
    feed.stop();
    expect(out[0]?.snapshot?.status).toMatchObject({ fileCount: 0, docsPresent: [] });
    expect(out[0]?.snapshot?.evidence[0]).toEqual({
      id: 0,
      subject: "",
      verdict: "",
      source: "",
      reference: "",
      stale: false,
      staleReasons: [],
    });
  });

  it("证据最多带 maxEvidence 条，留最新的", async () => {
    const { feed, world, out } = make({ maxEvidence: 2 });
    world.evidence = [1, 2, 3].map((id) => ({
      id,
      subject: `e${id}`,
      verdict: "pass",
      source: "tool",
      reference: "",
      stale: false,
      staleReasons: [],
    }));
    await feed.start();
    feed.stop();
    expect(out[0]?.snapshot?.evidence.map((e) => e.id)).toEqual([2, 3]);
  });

  it("报过的错恢复之后，再连续失败还会再报一次", async () => {
    const { feed, world, out } = make({ failuresBeforeError: 2 });
    await feed.start();
    world.failStatus = true;
    await feed.refresh();
    await feed.refresh();
    expect(out.filter((m) => m.error)).toHaveLength(1);
    world.failStatus = false;
    await feed.refresh();
    world.failStatus = true;
    await feed.refresh();
    await feed.refresh();
    feed.stop();
    expect(out.filter((m) => m.error)).toHaveLength(2);
  });

  it("配置里的核对间隔变成选项，没配就不覆盖默认", () => {
    expect(boardOptions({ boardPollMs: 700 })).toEqual({ minIntervalMs: 700 });
    expect(boardOptions({})).toEqual({});
  });

  it("latest 是最近发出去的那条", async () => {
    const { feed, out } = make();
    expect(feed.latest()).toBeUndefined();
    await feed.start();
    feed.stop();
    expect(feed.latest()).toBe(out[0]);
  });

  it("支持 Evidence DAG 的宿主：解析签名/溯源字段，并行加载需求覆盖矩阵与拓扑重检步骤，异常时优雅降级", async () => {
    const calls: string[] = [];
    let failRtm = false;
    const dagHost: BoardHost = {
      async callTool(name) {
        calls.push(name);
        if (name === "workspace_status") {
          return {
            isError: false,
            text: "",
            structuredContent: {
              mode: "managed",
              handoverMode: "host_controlled",
              approvalEpoch: 2,
              docsPresent: ["project.md"],
              fileCount: 4,
              projectDigest: "dag-1",
              staleEvidenceCount: 1,
              openDefeatersCount: 1,
              unverifiedRequirementsCount: 1,
              tamperedNodesCount: 1,
              dagNodeCount: 5,
              logProblems: ["DAG node abc failed signature"],
            },
          };
        }
        if (name === "workspace_list_evidence") {
          return {
            isError: false,
            text: "",
            structuredContent: {
              evidence: [
                {
                  id: 1,
                  subject: "U1 供电电压",
                  verdict: "pass",
                  source: "datasheet",
                  reference: "ds-1",
                  stale: true,
                  staleReasons: ["requirement R-1 changed: text modified"],
                  nodeId: "a".repeat(64),
                  signerTrust: "verifiedLocal",
                  integrity: "sound",
                  dependsOn: ["req:R-1"],
                  openDefeaters: ["b".repeat(64)],
                  quotes: [{ datasheet: "c".repeat(64), page: 4, text: "VCC = 3.3V ± 5%" }],
                  review: { role: "reviewer", model: "claude", independent: true, outcome: "no_issues" },
                  originals: { state: "missing", missing: ["runs/r1/out.json"], changed: [] },
                },
                {
                  id: 2,
                  subject: "旧版检查",
                  verdict: "fail",
                  source: "tool",
                  reference: "old",
                  stale: false,
                  staleReasons: [],
                  superseded: true,
                },
              ],
              logProblems: ["DAG node abc failed signature", "line 3 corrupted"],
            },
          };
        }
        if (name === "workspace_requirements_matrix") {
          if (failRtm) return { isError: true, text: "unknown tool" };
          return {
            isError: false,
            text: "",
            structuredContent: {
              requirements: [
                {
                  requirementId: "R-1",
                  status: "defeated",
                  activePassCount: 1,
                  openDefeaterCount: 1,
                  staleSupportCount: 0,
                },
                {
                  requirementId: "R-2",
                  status: "verified",
                  activePassCount: 2,
                  openDefeaterCount: 0,
                  staleSupportCount: 0,
                },
              ],
            },
          };
        }
        if (name === "workspace_recheck_plan") {
          return {
            isError: false,
            text: "",
            structuredContent: {
              steps: [
                {
                  depth: 0,
                  pluginId: "nexteda.eda-jlceda",
                  tool: "jlceda_check_design",
                  staleInputs: ["hardware/sch.epro"],
                  affectedClaims: ["a".repeat(64)],
                },
              ],
            },
          };
        }
        if (name === "plugins_list") return { isError: false, text: JSON.stringify({ plugins: [] }) };
        return { isError: true, text: "unknown" };
      },
    };
    const out: BoardMessage[] = [];
    const feed = new BoardFeed(dagHost, (m) => out.push(m), { now: () => clock });
    await feed.start();
    const snap = out[0]?.snapshot;
    expect(snap?.status).toMatchObject({
      openDefeatersCount: 1,
      unverifiedRequirementsCount: 1,
      tamperedNodesCount: 1,
      dagNodeCount: 5,
    });
    expect(snap?.logProblems).toEqual(["DAG node abc failed signature", "line 3 corrupted"]);
    expect(snap?.evidence[0]).toMatchObject({
      nodeId: "a".repeat(64),
      signerTrust: "verifiedLocal",
      openDefeaters: ["b".repeat(64)],
      dependsOn: ["req:R-1"],
      quotes: [{ datasheet: "c".repeat(64), page: 4, text: "VCC = 3.3V ± 5%" }],
      review: { role: "reviewer", model: "claude", independent: true, outcome: "no_issues" },
      originals: { state: "missing", missing: ["runs/r1/out.json"], changed: [] },
    });
    expect(snap?.evidence[1]?.superseded).toBe(true);
    expect(snap?.requirements?.map((r) => [r.requirementId, r.status])).toEqual([
      ["R-1", "defeated"],
      ["R-2", "verified"],
    ]);
    expect(snap?.recheckSteps).toEqual([
      {
        depth: 0,
        pluginId: "nexteda.eda-jlceda",
        tool: "jlceda_check_design",
        staleInputs: ["hardware/sch.epro"],
        affectedClaims: ["a".repeat(64)],
      },
    ]);

    // 即使 workspace_requirements_matrix 返回错误，也不影响主快照推送
    failRtm = true;
    feed.notifyUpdated();
    await feed.refresh();
    feed.stop();
    expect(out).toHaveLength(2);
    expect(out[1]?.error).toBeUndefined();
    expect(out[1]?.snapshot?.requirements).toBeUndefined();
    expect(calls).toContain("workspace_requirements_matrix");
    expect(calls).toContain("workspace_recheck_plan");
  });
});
