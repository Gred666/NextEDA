import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { DECLINED } from "../../shared/agent-protocol";
import { explainProblem } from "../../shared/problem";
import type { AgentPart } from "./chat-state";
import { summarizeCall, summarizeTool } from "./tool-summary";

type Tool = Extract<AgentPart, { type: "tool" }>;
const tool = (name: string, extra: Partial<Tool> = {}): Tool => ({
  type: "tool",
  callId: 0,
  name,
  input: "{}",
  ...extra,
});

describe("summarizeCall：做了什么、对哪个文件", () => {
  it("宿主的工具各有一句话，带上对象", () => {
    expect(summarizeCall(tool("workspace_read_file", { args: { path: "hardware/a.txt" } }))).toBe(
      "读取文件：hardware/a.txt",
    );
    expect(
      summarizeCall(tool("workspace_create_workcopy", { args: { runId: "r1", scope: "hardware/b" } })),
    ).toBe("做一份副本，改动先在副本里做（hardware/b）");
    expect(summarizeCall(tool("workspace_promote_workcopy", { args: { runId: "r1" } }))).toBe(
      "把改动写进你的工程",
    );
    expect(summarizeCall(tool("workspace_confirm_signer", { args: { publicKey: "ab", name: "李雷" } }))).toBe(
      "请你确认「李雷」签的结论算不算数",
    );
    expect(summarizeCall(tool("workspace_record_evidence", { args: { subject: "上拉电阻核对" } }))).toBe(
      "记下结论「上拉电阻核对」",
    );
    expect(summarizeCall(tool("exec_project_command", { args: { command: "python check.py" } }))).toBe(
      "运行命令：python check.py",
    );
  });

  it("批量脚本写它自己说的目的", () => {
    expect(
      summarizeCall(tool("run_tool_script", { args: { code: "return 1", purpose: "查 40 个器件" } })),
    ).toBe("跑一段脚本：查 40 个器件");
    expect(summarizeCall(tool("run_tool_script"))).toBe("跑一段脚本");
  });

  it("列文件用 prefix、读数据包用 path（宿主的参数名）", () => {
    expect(summarizeCall(tool("workspace_list_files", { args: { prefix: "hardware/" } }))).toBe(
      "列出文件：hardware/",
    );
    expect(summarizeCall(tool("pack_read", { args: { pluginId: "p", path: "skills/a.md" } }))).toBe(
      "查资料：skills/a.md",
    );
  });

  it("参数缺失或不全时只写动作，不写「undefined」", () => {
    expect(summarizeCall(tool("workspace_read_file"))).toBe("读取文件");
    expect(summarizeCall(tool("workspace_create_workcopy", { args: {} }))).toBe(
      "做一份副本，改动先在副本里做",
    );
    expect(summarizeCall(tool("workspace_read_file", { args: { path: 5 } }))).toBe("读取文件");
  });

  it("过长的对象名截断，命令留得长一点", () => {
    expect(summarizeCall(tool("workspace_read_file", { args: { path: "p".repeat(200) } }))).toBe(
      `读取文件：${"p".repeat(60)}…`,
    );
    expect(summarizeCall(tool("exec_project_command", { args: { command: "c".repeat(200) } }))).toBe(
      `运行命令：${"c".repeat(80)}…`,
    );
  });

  it("插件工具用它自己起的名字，谁的都一样；没起的保留工具名", () => {
    expect(summarizeCall(tool("acme_thermal__solve", { title: "算散热" }))).toBe("算散热");
    expect(summarizeCall(tool("acme_thermal__solve"))).toBe("用插件做一步（solve）");
    expect(summarizeCall(tool("something_new"))).toBe("调用 something_new");
  });
});

describe("summarizeTool：结果如何", () => {
  it("还没结果是在跑；被拦下说原因；失败取第一行", () => {
    expect(summarizeTool(tool("workspace_status")).state).toBe("running");
    expect(
      summarizeTool(
        tool("workspace_promote_workcopy", { blocked: "Tool is blocked in readonly mode.\n更多" }),
      ),
    ).toMatchObject({
      state: "blocked",
      outcome: "已拦截：Tool is blocked in readonly mode.",
    });
    expect(
      summarizeTool(tool("workspace_read_file", { result: { isError: true, text: "no such file\ntrace" } })),
    ).toMatchObject({
      state: "failed",
      outcome: "失败：no such file",
    });
    expect(summarizeTool(tool("workspace_read_file", { result: { isError: true, text: "" } })).outcome).toBe(
      "失败：没有说明",
    );
  });

  it("读得出数就读出来", () => {
    const done = (name: string, text: string) =>
      summarizeTool(tool(name, { result: { isError: false, text } })).outcome;
    expect(done("workspace_list_files", JSON.stringify({ files: [{}, {}, {}], truncated: true }))).toBe(
      "3 个文件（列表被截断）",
    );
    expect(done("workspace_list_evidence", JSON.stringify({ evidence: [{}] }))).toBe("1 条证据");
    expect(done("workspace_create_workcopy", JSON.stringify({ fileCount: 2 }))).toBe("完成，复制了 2 个文件");
    expect(done("workspace_status", JSON.stringify({ fileCount: 9, staleEvidenceCount: 2 }))).toBe(
      "9 个文件，2 条证据已失效",
    );
    expect(done("plugins_list", JSON.stringify({ plugins: [{}, {}] }))).toBe("2 个插件");
    expect(done("exec_project_command", "hello\nworld")).toBe("完成：hello");
    expect(done("exec_project_command", "")).toBe("完成，没有输出");
  });

  it("读不出就只说完成，不猜", () => {
    const done = (name: string, text: string) =>
      summarizeTool(tool(name, { result: { isError: false, text } })).outcome;
    expect(done("workspace_list_files", "不是 JSON")).toBe("完成");
    expect(done("workspace_list_files", JSON.stringify({ files: "x" }))).toBe("完成");
    expect(done("anything", "{}")).toBe("完成");
  });
});

it("运行时的「不允许」换成普通话，不带内部工具名", () => {
  const got = summarizeTool(
    tool("nexteda_eda_jlceda__jlceda_read_board", {
      blocked: 'Tool "nexteda_eda_jlceda__jlceda_read_board" is not permitted for agent "lead".',
    }),
  );
  expect(got.outcome).toBe("已拦截：这个工具现在不能用");
});

it("没让执行的步骤，重开后和进行中说的一样：只读、没让运行的命令、用户不同意", () => {
  const outcome = (name: string, blocked: string, result = blocked) => {
    const live = summarizeTool(tool(name, { blocked }));
    // 重开后摆回来的只有结果的文字
    expect(summarizeTool(tool(name, { result: { isError: true, text: result } }))).toEqual(live);
    return live.outcome;
  };
  const command = (blockedReason: string) =>
    JSON.stringify({ executed: false, exitCode: null, blockedReason });
  const exec = "exec_project_command";
  expect(outcome("x__write", 'Tool "x__write" is blocked in untrusted/readonly project mode.')).toBe(
    "已拦截：项目是只读的",
  );
  expect(outcome(exec, "没有连上项目宿主", command("没有连上项目宿主"))).toBe("已拦截：没有连上项目宿主");
  expect(outcome("x__order", DECLINED)).toBe("你没有同意，没有执行");
  expect(outcome(exec, DECLINED, command(DECLINED))).toBe("你没有同意，没有执行");
  // 别的错误里引了这句话的，仍是失败
  expect(
    summarizeTool(
      tool("x", { result: { isError: true, text: '日志：Tool "y" is not permitted for agent "z".' } }),
    ).state,
  ).toBe("failed");
});

it("调用没传完整、工具不存在，也换成普通话", () => {
  const outcome = (blocked: string) => {
    const live = summarizeTool(tool("x", { blocked }));
    // 重开后摆回来的只有结果的文字，说的要一样
    const text = { isError: true, text: blocked };
    expect(summarizeTool(tool("x", { result: text }))).toEqual(live);
    return live.outcome;
  };
  expect(outcome("The call did not run: your reply hit the output limit")).toBe(
    "已拦截：调用内容不完整，没有执行",
  );
  expect(outcome('Tool "x" does not exist. Closest tools: y.')).toBe("已拦截：没有这个工具");
});

it("授权没成功：认得出的原因说人话并带原话，认不出的只给原话", () => {
  const raw = "系统无法将文件移到不同的磁盘驱动器。 (os error 17)";
  expect(explainProblem(raw).text).toContain("应用数据目录写不进去");
  expect(explainProblem(raw).detail).toBe(raw);
  expect(explainProblem("boom (os error 5)").text).toContain("没有权限");
});

it("用户不同意不算出错", () => {
  const declined = summarizeTool(
    tool("nexteda_experience__experience_write", {
      result: { isError: true, text: "not written: the user did not approve the change" },
    }),
  );
  expect(declined).toMatchObject({ outcome: "你没有同意，没有执行", state: "done" });
});

// tool-surface/ 是宿主和各插件对外的工具清单（CI 拿它和实际工具比对）
describe("工具清单里的每个工具都有一句普通话", () => {
  const dir = join(__dirname, "../../../../../tool-surface");
  type Listed = { name: string; title?: string; annotations?: { title?: string } };
  const listed = (file: string) =>
    (JSON.parse(readFileSync(join(dir, file), "utf8")) as { tools: Listed[] }).tools;

  it("宿主的工具写在这里", () => {
    const tools = listed("host.json");
    expect(tools.length).toBeGreaterThan(1);
    expect(tools.map((t) => summarizeCall(tool(t.name))).filter((said) => said.startsWith("调用 "))).toEqual(
      [],
    );
  });

  it("运行时自己的工具也写在这里", () => {
    const src = join(__dirname, "../../../../../packages/agent-runtime/src");
    const own = readdirSync(src)
      .filter((f) => f.endsWith(".ts"))
      .flatMap((f) => [...readFileSync(join(src, f), "utf8").matchAll(/_TOOL_NAME = "(\w+)"/g)])
      .map(([, name = ""]) => name);
    expect(own.length).toBeGreaterThan(5);
    expect(own.filter((name) => summarizeCall(tool(name)).startsWith("调用 "))).toEqual([]);
  });

  it("插件的工具自己起中文名字", () => {
    // plugin-manager.json 是应用自己调的插件管理服务，不接给模型，对话里不会出现
    const files = readdirSync(dir).filter((f) => f !== "plugin-manager.json" && f !== "host.json");
    expect(files.length).toBeGreaterThan(1);
    const unnamed = files.flatMap((f) =>
      listed(f)
        .filter((t) => !/[\u4e00-\u9fff]/.test(t.title ?? t.annotations?.title ?? ""))
        .map((t) => `${f}: ${t.name}`),
    );
    expect(unnamed).toEqual([]);
  });
});
