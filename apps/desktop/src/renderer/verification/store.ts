// 核验面板的界面状态：向核心问当前工程和它的报告，把结果转成视图。真源在核心，这里只存最近一次的视图。
import { create } from "zustand";
import { RpcErrorCode } from "../../protocol/generated";
import type { VerificationBridge } from "../../shared/bridge";
import { failureView, NO_PROJECT, resultView } from "./adapt";
import type { PanelView } from "./model";

/** 查询中为 null */
export const useVerification = create<{ view: PanelView | null }>(() => ({ view: null }));

async function ask(bridge: VerificationBridge, retried = false): Promise<PanelView> {
  const current = await bridge.projectCurrent();
  if (!current.ok) return failureView(current);
  const { projectId } = current.value;
  if (projectId === null) return NO_PROJECT;
  const report = await bridge.report({ projectId });
  if (report.ok) return resultView(report.value);
  // 1003：两次请求之间工程换了，重查一次绑定；还不行就如实报错
  if (report.code === RpcErrorCode.TARGET_NOT_FOUND && !retried) return ask(bridge, true);
  return failureView(report);
}

// 每次查询一个代次，晚到的旧结果丢掉
let generation = 0;

export async function query(bridge: VerificationBridge): Promise<void> {
  const mine = ++generation;
  useVerification.setState({ view: null });
  const view = await ask(bridge);
  if (mine === generation) useVerification.setState({ view });
}
