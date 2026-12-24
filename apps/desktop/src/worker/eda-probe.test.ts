import type { HostToolResult } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import type { EdaStatus } from "../shared/agent-protocol";
import { classifyProbe, EDA_PLUGIN_ID, type EdaHost, EdaProbe, PINS_TOOL, PROBE_TOOL } from "./eda-probe";

const ok = (payload: object): HostToolResult => ({
  isError: false,
  text: JSON.stringify(payload),
  structuredContent: payload as Record<string, unknown>,
});
/** 插件出错的样子：`{ status: "failed", errorKind: "failed", message }`（plugins/eda-jlceda/src/mcp.rs 的 tool_error_result） */
const failed = (message: string): HostToolResult => {
  const payload = { status: "failed", errorKind: "failed", doNotReplay: false, message };
  return { isError: true, text: JSON.stringify(payload), structuredContent: payload };
};

describe("classifyProbe：把 jlceda_probe 的结果翻成界面状态", () => {
  it("装了、版本验证过：就绪；比基线新但接口比对通过：就绪并带提示", () => {
    expect(
      classifyProbe(
        ok({
          build: "4.1.123.e61f456f",
          compatibility: { status: "exact_match", build: "4.1.123.e61f456f" },
        }),
      ),
    ).toEqual({ state: "ready", build: "4.1.123.e61f456f", warning: false });
    expect(
      classifyProbe(
        ok({
          build: "4.1.128.eafc08c8",
          compatibility: { status: "compatible_with_warning", build: "4.1.128.eafc08c8", baseline: "x" },
        }),
      ),
    ).toEqual({ state: "ready", build: "4.1.128.eafc08c8", warning: true });
  });

  it("没找到嘉立创：未安装（插件的原话）", () => {
    expect(
      classifyProbe(failed("found 0 official CLI candidates; configure the absolute executable path")),
    ).toEqual({ state: "not_installed" });
  });

  it("版本不认识：太旧、大版本变了、接口变了；带上版本号和原话", () => {
    expect(classifyProbe(failed("CLI 4.1.99.abcd is older than reviewed baseline 4.1.123.e61f456f"))).toEqual(
      {
        state: "unsupported",
        build: "4.1.99.abcd",
        message: "CLI 4.1.99.abcd is older than reviewed baseline 4.1.123.e61f456f",
      },
    );
    expect(
      classifyProbe(
        failed(
          "CLI 5.0.1 is a new major version; the API baseline 4.1.123.e61f456f must be re-reviewed before use",
        ),
      ),
    ).toMatchObject({ state: "unsupported", build: "5.0.1" });
    expect(
      classifyProbe(
        failed(
          "CLI 4.2.0 has breaking API drift against reviewed baseline 4.1.123.e61f456f in core_session: x",
        ),
      ),
    ).toMatchObject({ state: "unsupported", build: "4.2.0" });
  });

  it("别的错误：检查没成功，带原话（超长截断）；多个候选不算没装", () => {
    expect(
      classifyProbe(
        failed(
          "could not compare the API of CLI 4.1.128.ab with the reviewed 4.1.123.e61f456f, so nothing was run; try again",
        ),
      ),
    ).toMatchObject({ state: "failed" });
    expect(
      classifyProbe(failed("found 2 official CLI candidates; configure the absolute executable path")),
    ).toEqual({
      state: "failed",
      message: "found 2 official CLI candidates; configure the absolute executable path",
    });
    const long = classifyProbe(failed("x".repeat(1000)));
    expect(long.state === "failed" && long.message.length).toBeLessThan(400);
    expect(classifyProbe({ isError: true, text: "plain text error" })).toEqual({
      state: "failed",
      message: "plain text error",
    });
    expect(classifyProbe({ isError: true, text: "" })).toEqual({ state: "failed", message: "没有说明原因" });
  });

  it("成功但没有兼容性结论：不当成就绪", () => {
    expect(classifyProbe(ok({ build: "4.1.123" })).state).toBe("failed");
    expect(classifyProbe({ isError: false, text: "not json" }).state).toBe("failed");
  });
});

function fakeHost(options: {
  plugins?: unknown[];
  pinned?: boolean;
  probe?: HostToolResult | Error;
  pins?: () => Promise<HostToolResult>;
}) {
  const calls: { name: string; args: Record<string, unknown>; timeoutMs?: number }[] = [];
  const state = { pinned: options.pinned ?? true, plugins: options.plugins };
  const host: EdaHost = {
    async listTools() {
      return state.pinned
        ? [{ name: PROBE_TOOL }, { name: "workspace_status" }]
        : [{ name: "workspace_status" }];
    },
    async callTool(name, args, opts) {
      calls.push({ name, args, ...(opts?.timeoutMs ? { timeoutMs: opts.timeoutMs } : {}) });
      if (name === "plugins_list") {
        return ok({
          plugins: state.plugins ?? [{ id: EDA_PLUGIN_ID, process: { state: "running", tools: 8 } }],
        });
      }
      if (name === PROBE_TOOL) {
        const r =
          options.probe ??
          ok({ build: "4.1.123", compatibility: { status: "exact_match", build: "4.1.123" } });
        if (r instanceof Error) throw r;
        return r;
      }
      if (name === PINS_TOOL) {
        const r = await (options.pins?.() ?? Promise.resolve(ok({ status: "pinned" })));
        if (!r.isError) state.pinned = true;
        return r;
      }
      throw new Error(`unexpected ${name}`);
    },
  };
  const seen: EdaStatus[] = [];
  const probe = new EdaProbe(host, (s) => seen.push(s), { startupWaitMs: 50, startupPollMs: 5 });
  return { probe, calls, seen, state, host };
}

describe("EdaProbe", () => {
  it("装好了：检查中 → 就绪；探测调用带长超时", async () => {
    const { probe, calls, seen } = fakeHost({});
    await probe.check();
    expect(seen.map((s) => s.state)).toEqual(["checking", "ready"]);
    expect(calls.find((c) => c.name === PROBE_TOOL)?.timeoutMs).toBeGreaterThanOrEqual(120_000);
    expect(probe.latest()).toMatchObject({ state: "ready" });
  });

  it("工具还没授权：不去调探测（不碰嘉立创），说要授权", async () => {
    const { probe, calls } = fakeHost({ pinned: false });
    await probe.check();
    expect(probe.latest()).toEqual({ state: "needs_authorization" });
    expect(calls.some((c) => c.name === PROBE_TOOL)).toBe(false);
  });

  it("没有嘉立创插件、插件起不来或退出了：各说各的", async () => {
    expect(await statusWith({ plugins: [] })).toEqual({ state: "plugin_missing" });
    expect(
      await statusWith({
        plugins: [{ id: EDA_PLUGIN_ID, process: { state: "failed", reason: "entry not found" } }],
      }),
    ).toEqual({ state: "failed", message: "嘉立创插件没有运行：entry not found" });
    expect(
      await statusWith({
        plugins: [{ id: EDA_PLUGIN_ID, process: { state: "exited", reason: "exit code 3" } }],
      }),
    ).toMatchObject({ state: "failed" });
  });

  it("插件还在启动：等它起来再查，不误报「要授权」", async () => {
    const { probe, state } = fakeHost({
      plugins: [{ id: EDA_PLUGIN_ID, process: { state: "starting" } }],
    });
    state.plugins = [{ id: EDA_PLUGIN_ID, process: { state: "starting" } }];
    setTimeout(() => {
      state.plugins = [{ id: EDA_PLUGIN_ID, process: { state: "running" } }];
    }, 20);
    await probe.check();
    expect(probe.latest().state).toBe("ready");
  });

  it("探测抛错（超时、宿主断了）：检查没成功，带原因", async () => {
    expect(await statusWith({ probe: new Error("Request timed out") })).toEqual({
      state: "failed",
      message: "Request timed out",
    });
  });

  it("检查中又来请求：并进同一次，只探测一回", async () => {
    const { probe, calls } = fakeHost({});
    await Promise.all([probe.check(), probe.check(), probe.check()]);
    expect(calls.filter((c) => c.name === PROBE_TOOL)).toHaveLength(1);
  });

  it("授权：授权卡开着时显示「授权中」，同意后重新检查到就绪；再点不会发第二张", async () => {
    let release: () => void = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    const { probe, calls, seen } = fakeHost({
      pinned: false,
      pins: async () => {
        await gate;
        return ok({ status: "pinned" });
      },
    });
    await probe.check();
    expect(probe.latest().state).toBe("needs_authorization");
    const first = probe.authorize(EDA_PLUGIN_ID);
    void probe.authorize(EDA_PLUGIN_ID);
    await probe.check(); // 授权卡开着时的检查不改状态
    expect(probe.latest()).toEqual({ state: "authorizing" });
    release();
    await first;
    expect(calls.filter((c) => c.name === PINS_TOOL)).toEqual([
      { name: PINS_TOOL, args: { pluginId: EDA_PLUGIN_ID }, timeoutMs: 15 * 60_000 },
    ]);
    expect(probe.latest().state).toBe("ready");
    expect(seen.map((s) => s.state).slice(-3)).toEqual(["authorizing", "checking", "ready"]);
  });

  it("授权被拒（宿主的原话）：回到「要授权」，不当成失败", async () => {
    const { probe } = fakeHost({
      pinned: false,
      pins: async () => ({ isError: true, text: "not written: the user did not approve the change" }),
    });
    await expect(probe.authorize(EDA_PLUGIN_ID)).resolves.toBeUndefined();
    expect(probe.latest()).toEqual({ state: "needs_authorization" });
  });

  it("授权写不进去：返回原因，状态回到「要授权」而不是停在授权中", async () => {
    for (const pins of [
      async () => ({ isError: true, text: "failed to rename pin file (os error 17)" }),
      async () => {
        throw new Error("failed to rename pin file (os error 17)");
      },
    ]) {
      const { probe } = fakeHost({ pinned: false, pins });
      await expect(probe.authorize(EDA_PLUGIN_ID)).resolves.toBe("failed to rename pin file (os error 17)");
      expect(probe.latest()).toEqual({ state: "needs_authorization" });
    }
  });
});

async function statusWith(options: Parameters<typeof fakeHost>[0]): Promise<EdaStatus> {
  const { probe } = fakeHost(options);
  await probe.check();
  return probe.latest();
}

describe("助手在对话里做的事，提示跟着变", () => {
  const settled = () => new Promise((resolve) => setTimeout(resolve, 20));

  it("对话里授权成功：先写在等你回答，做完重新查，提示消失；项目菜单也重读", async () => {
    let reloads = 0;
    const host = fakeHost({ pinned: false });
    await host.probe.check();
    const wrapped = host.probe.wrap(host.host, () => reloads++);
    await wrapped.callTool(PINS_TOOL, { pluginId: EDA_PLUGIN_ID });
    await settled();
    expect(host.seen.map((s) => s.state)).toEqual([
      "checking",
      "needs_authorization",
      "authorizing",
      "checking",
      "ready",
    ]);
    expect(reloads).toBe(1);
  });

  it("不同意、授权出错：还是要授权", async () => {
    for (const pins of [
      async () => ({ isError: true, text: "the user did not approve" }),
      async () => Promise.reject(new Error("boom")),
    ]) {
      const h = fakeHost({ pinned: false, pins });
      await h.probe.check();
      await h.probe
        .wrap(h.host)
        .callTool(PINS_TOOL, { pluginId: EDA_PLUGIN_ID })
        .catch(() => undefined);
      await settled();
      expect(h.probe.latest()).toEqual({ state: "needs_authorization" });
    }
  });

  it("就绪后插件调用出错（撤销授权、换了版本）：重新查出要授权；成功的调用不重查", async () => {
    const h = fakeHost({});
    await h.probe.check();
    const raw = h.host.callTool.bind(h.host);
    let fail = false;
    h.host.callTool = async (name, args, opts) =>
      name === "nexteda_eda_jlceda__jlceda_read_board"
        ? { isError: fail, text: "tool pins do not match" }
        : raw(name, args, opts);
    const wrapped = h.probe.wrap(h.host);
    await wrapped.callTool("nexteda_eda_jlceda__jlceda_read_board", {});
    await settled();
    expect(h.seen).toHaveLength(2);
    fail = true;
    h.state.pinned = false;
    await wrapped.callTool("nexteda_eda_jlceda__jlceda_read_board", {});
    await settled();
    expect(h.probe.latest()).toEqual({ state: "needs_authorization" });
  });

  it("授权时正好在查：查完再查一次，不停在旧结论上", async () => {
    const h = fakeHost({ pinned: false });
    const listTools = h.host.listTools.bind(h.host);
    let release = () => {};
    const gate = new Promise<void>((resolve) => {
      release = resolve;
    });
    // 在查的那一次已经读到了授权前的工具表，还没下结论
    h.host.listTools = async () => {
      const before = await listTools();
      await gate;
      return before;
    };
    const first = h.probe.check();
    await settled();
    await h.probe.wrap(h.host).callTool(PINS_TOOL, { pluginId: "another" });
    release();
    await first;
    await settled();
    expect(h.probe.latest().state).toBe("ready");
  });
});
