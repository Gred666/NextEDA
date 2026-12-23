import { describe, expect, it } from "vitest";
import { explainProblem } from "./problem";

describe("错误原话变成人话", () => {
  it("认得出的原因：说能做什么，原话留在细节里", () => {
    for (const [raw, expected] of [
      ["嘉立创插件没有运行：plugin x executable C:\\a\\b.exe not found next to the host", "缺少需要的文件"],
      ["plugin nexteda.eda-jlceda needs Node: set NEXTEDA_NODE", "缺少运行插件要用的组件"],
      ["rename failed (os error 17)", "应用数据目录写不进去"],
      ["EPERM: operation not permitted, open 'x'", "没有权限"],
      ["write ENOSPC", "磁盘空间不够"],
      ["request timed out", "等了太久"],
      ["MCP error -32000: Connection closed", "中途退出"],
    ] as const) {
      const p = explainProblem(raw);
      expect(p.text).toContain(expected);
      expect(p.detail).toBe(raw);
      expect(p.text).not.toContain(raw);
    }
  });

  it("本来就是中文人话的原样给；认不出的英文、带路径的中文都收进细节", () => {
    expect(explainProblem("文件夹不在了")).toEqual({ text: "文件夹不在了" });
    expect(explainProblem("嘉立创插件的检查结果看不懂（没有兼容性结论）")).toEqual({
      text: "嘉立创插件的检查结果看不懂（没有兼容性结论）",
    });
    for (const raw of [
      "unknown variant `foo`, expected one of",
      "读不了 C:\\Users\\someone\\x.json",
      "读不了 /home/someone/x/y.json",
      "失败：the tool could not be started",
      "",
    ]) {
      const p = explainProblem(raw);
      expect(p.text).toContain("出了没有料到的错");
      expect(p.detail).toBe(raw);
    }
  });
});
