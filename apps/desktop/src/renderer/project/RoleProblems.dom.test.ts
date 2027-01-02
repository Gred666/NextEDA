// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it } from "vitest";
import { RoleProblems } from "./RoleProblems";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

it("没打开项目时自己的角色也会写错：怎么生效的那句话那时候也得做得到", () => {
  const box = document.body.appendChild(document.createElement("div"));
  const root = createRoot(box);
  const problems = [
    { file: "a.md", source: "user" as const, name: "a", message: "没有写 description。", loaded: false },
  ];
  act(() => root.render(createElement(RoleProblems, { problems })));
  expect(box.textContent).toContain("改好后重新启动应用就会生效。");
  expect(box.textContent).not.toContain("项目");
  act(() => root.unmount());
});
