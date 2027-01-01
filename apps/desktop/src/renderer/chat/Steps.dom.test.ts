// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it } from "vitest";
import { Steps } from "./Steps";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it("收着的步骤不画里面的：点开才有每一步，再点开才有参数和结果；收回去还留着", () => {
  const tools = ["甲", "乙"].map((path, callId) => ({
    type: "tool" as const,
    callId,
    name: "workspace_read_file",
    input: JSON.stringify({ path }),
    args: { path },
    result: { isError: false, text: `${path}的内容` },
  }));
  const box = document.body.appendChild(document.createElement("div"));
  const root = createRoot(box);
  act(() => root.render(createElement(Steps, { tools, live: false, asking: false })));
  const toggle = (n: number, open: boolean) =>
    act(() => {
      const fold = box.querySelectorAll("details")[n] as HTMLDetailsElement;
      fold.open = open;
      // jsdom 晚一拍才发，这里直接发
      fold.dispatchEvent(new Event("toggle"));
    });

  expect(box.textContent).toBe("做了 2 步");
  toggle(0, true);
  expect(box.textContent).toBe("做了 2 步读取文件：甲完成读取文件：乙完成");
  toggle(2, true);
  expect(box.textContent).toContain("乙的内容");
  expect(box.textContent).not.toContain("甲的内容");
  toggle(0, false);
  expect(box.textContent).toContain("乙的内容");
  act(() => root.unmount());
});
