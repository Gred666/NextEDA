import { beforeEach, describe, expect, it } from "vitest";
import { RpcErrorCode, type VerificationReportResult } from "../../protocol/generated";
import type { Outcome, VerificationBridge } from "../../shared/bridge";
import { query, useVerification } from "./store";

type Report = Outcome<VerificationReportResult>;
const noProject: Report = { ok: true, value: { status: "unavailable", reason: "noProject" } };

/** 按顺序回答：每次 projectCurrent、report 各取下一个 */
function bridge(
  projects: (string | null | "down")[],
  reports: Report[],
): VerificationBridge & { calls: string[] } {
  const calls: string[] = [];
  return {
    calls,
    async projectCurrent() {
      const next = projects.shift();
      calls.push("project");
      return next === "down"
        ? { ok: false, reason: "核心启动失败" }
        : { ok: true, value: { projectId: next ?? null } };
    },
    async report(params) {
      calls.push(`report:${params.projectId}`);
      return reports.shift() ?? noProject;
    },
  };
}

beforeEach(() => useVerification.setState({ view: null }));

describe("核验查询", () => {
  it("没有工程：不再查报告，显示没有工程", async () => {
    const b = bridge([null], []);
    await query(b);
    expect(useVerification.getState().view).toEqual({ kind: "unavailable", reason: "noProject" });
    expect(b.calls).toEqual(["project"]);
  });

  it("连不上核心：显示连接失败，不是空白", async () => {
    await query(bridge(["down"], []));
    expect(useVerification.getState().view).toEqual({
      kind: "error",
      cause: "connection",
      detail: "核心启动失败",
    });
  });

  it("有工程：按这个工程查报告，核心说不可用就如实显示", async () => {
    const b = bridge(["pr1"], [{ ok: true, value: { status: "unavailable", reason: "computing" } }]);
    await query(b);
    expect(b.calls).toEqual(["project", "report:pr1"]);
    expect(useVerification.getState().view).toEqual({ kind: "unavailable", reason: "computing" });
  });

  it("报告回 1003：重查一次绑定，再不行如实报错，不无限重试", async () => {
    const gone: Report = { ok: false, reason: "没有这个工程", code: RpcErrorCode.TARGET_NOT_FOUND };
    const b = bridge(
      ["pr1", "pr2"],
      [gone, { ok: true, value: { status: "unavailable", reason: "computing" } }],
    );
    await query(b);
    expect(b.calls).toEqual(["project", "report:pr1", "project", "report:pr2"]);
    expect(useVerification.getState().view?.kind).toBe("unavailable");

    const twice = bridge(["pr1", "pr2"], [gone, gone]);
    await query(twice);
    expect(twice.calls).toHaveLength(4);
    expect(useVerification.getState().view).toMatchObject({ kind: "error", cause: "failed" });
  });

  it("查询中为 null；晚到的旧结果丢掉", async () => {
    let release: (() => void) | undefined;
    const slow: VerificationBridge = {
      projectCurrent: () =>
        new Promise((resolve) => (release = () => resolve({ ok: true, value: { projectId: null } }))),
      report: async () => noProject,
    };
    const first = query(slow);
    expect(useVerification.getState().view).toBeNull();
    const second = query(bridge(["down"], []));
    await second;
    release?.();
    await first;
    expect(useVerification.getState().view).toMatchObject({ kind: "error", cause: "connection" });
  });
});
