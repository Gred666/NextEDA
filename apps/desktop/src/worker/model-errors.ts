// 模型调用失败时，把 SDK 的错误翻成用户能照着做的话（#250：填错或额度不足时给出可操作的提示）。纯函数。
import {
  isOutOfCredit,
  isTooBigToLoad,
  retryDelayMs,
  retryReason,
  UnsupportedEffortError,
} from "@nexteda/agent-runtime";
import { explainProblem } from "../shared/problem";
import { PROVIDER_LABELS, type ProviderId } from "../shared/settings";
import { effortNames } from "./effort-text";

export interface ExplainedError {
  message: string;
  /** SDK 的原话，界面收在「技术细节」里 */
  detail?: string;
  /** 这类错误多半要去设置里改：界面给一个「打开设置」 */
  action?: "open-settings";
}

const statusOf = (err: unknown): number | undefined => {
  const status = (err as { status?: unknown } | null)?.status;
  return typeof status === "number" ? status : undefined;
};

const waitText = (seconds: number) => {
  if (seconds < 120) return `${Math.ceil(seconds)} 秒`;
  return seconds < 7200 ? `${Math.ceil(seconds / 60)} 分钟` : `${Math.ceil(seconds / 3600)} 小时`;
};

export function explainModelError(err: unknown, provider: string, model: string): ExplainedError {
  const original = err instanceof Error ? err.message : String(err);
  const vendor = PROVIDER_LABELS[provider as ProviderId] ?? provider;
  const status = statusOf(err);
  const settings = (message: string): ExplainedError => ({
    message,
    detail: original.slice(0, 2000),
    action: "open-settings",
  });

  // 运行时在发请求前就拦下了模型没有的档位
  if (err instanceof UnsupportedEffortError) {
    return {
      message: `${model} 没有思考强度「${effortNames([err.requested])}」。它能选：${effortNames(err.levels)}。到设置里改。`,
      action: "open-settings",
    };
  }
  if (/Missing API key/i.test(original)) return settings(`还没有设置 ${vendor} 的密钥。`);
  // 按文字认：运行记录里读回来的错误只剩文字
  const silent = /sent no content for (\d+) s/.exec(original);
  if (silent) {
    return settings(
      `${vendor} 连续 ${waitText(Number(silent[1]))}没有新内容，已经停止等待。再发一次试试，或到设置里换模型。`,
    );
  }
  const delayMs = retryDelayMs(err);
  if (delayMs) {
    return settings(
      `${vendor} 要求 ${waitText(delayMs / 1000)}后才能再试。到时再发，或在设置里换密钥或模型。`,
    );
  }
  // 额度和余额的状态码各家不同，先于状态码看
  if (isOutOfCredit(err)) {
    return settings(`${vendor} 的余额或额度不足。去它的控制台充值，或在设置里换一个密钥。`);
  }
  if (status === 401 || status === 403) {
    return settings(
      `${vendor} 拒绝了这个密钥（HTTP ${status}）：密钥填错、已被撤销，或没有这个模型的权限。到设置里重新填写。`,
    );
  }
  // 装模型的可能是局域网里另一台电脑，不说「本机」
  if (isTooBigToLoad(err)) {
    return settings(`内存不够，装不下模型「${model}」。关掉占内存的程序再试，或到设置里换小一点的模型。`);
  }
  // 回复中途断线时 fetch 只说 terminated；运行记录里读回来的只剩这个词
  const reason = original === "terminated" ? "connection" : retryReason(err);
  const notDone = (why: string): ExplainedError => ({
    message: `这一轮没有做完。${why}`,
    detail: original.slice(0, 2000),
  });
  if (reason === "rate_limit") {
    return settings(`${vendor} 说请求太频繁或额度用完（429）。等一会儿再试，或在设置里换密钥或模型。`);
  }
  if (reason === "overloaded") {
    return settings(`${vendor} 正忙，没能答完。过几分钟再发一次，或到设置里换模型。`);
  }
  if (reason === "server_error") return notDone(`${vendor} 的服务出错了。过几分钟再发一次。`);
  if (status === 404 || (status === 400 && /model/i.test(original))) {
    return settings(`${vendor} 不认识模型「${model}」，或你的账号没有它。到设置里改模型名。`);
  }
  if (
    status === undefined &&
    /ECONNREFUSED|ENOTFOUND|ETIMEDOUT|ECONNRESET|fetch failed|connect|timed? ?out/i.test(original)
  ) {
    return settings(`连不上 ${vendor}。检查网络和代理；自定义端点还要核对网址。`);
  }
  if (reason === "connection") return notDone(`和 ${vendor} 的连接断了。再发一次。`);
  // 不交给 explainProblem：对方的原话里提到 timeout、文件，说的不是这台电脑
  if (status !== undefined) {
    return notDone(`${vendor} 没有接受这次请求（HTTP ${status}）。再试一次；还不行就把技术细节发给维护者。`);
  }
  const { text, detail } = explainProblem(original);
  return { message: `这一轮没有做完。${text}`, ...(detail ? { detail: detail.slice(0, 2000) } : {}) };
}
