// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { BoardSnapshot, PageResult } from "../../shared/agent-protocol";
import { PageDesk } from "../page/page-bridge";
import type { ProjectActions } from "../project/useProjectActions";
import { Stage } from "./Stage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
beforeEach(() => {
  window.matchMedia = (() => ({ addEventListener() {}, removeEventListener() {} })) as never;
});
afterEach(() => {
  document.body.innerHTML = "";
});

const [A, B] = ["ui://a.viewer/board", "ui://b.viewer/map"];
const snapshot = (pages: Record<string, string>) =>
  ({
    evidence: [],
    requirements: [],
    logProblems: [],
    plugins: Object.entries(pages).map(([uri, title]) => ({
      id: uri,
      name: `${title}插件`,
      pages: [{ uri, title }],
    })),
  }) as unknown as BoardSnapshot;
const both = { [A]: "3D", [B]: "热图" };

function mount() {
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const open = vi.fn();
  const pageLink = { desk: new PageDesk(), open, call: () => {} };
  const props = {
    figure: null,
    parts: null,
    offline: false,
    hasProject: false,
    actions: {} as ProjectActions,
    pageLink,
    wanted: null as { uri: string } | null,
    onAuthorize: vi.fn(),
    flows: { items: [], workflows: null, models: null, act: () => {} },
    shown: { pages: {} as Record<string, PageResult>, latest: null as string | null },
  };
  const draw = (pages: Record<string, string>, over: Partial<typeof props> = {}) =>
    act(() => {
      Object.assign(props, over);
      root.render(createElement(Stage, { ...props, board: { snapshot: snapshot(pages) } }));
    });
  const selected = () => host.querySelector('[role="tab"][aria-selected="true"]')?.textContent;
  const tab = (name: string) =>
    [...host.querySelectorAll<HTMLElement>('[role="tab"]')].find((t) => t.textContent === name);
  return { host, open, draw, selected, tab };
}

it("插件的页跟在自己的四页后面，点开才去取，翻走了留着，停用了就回到检查页", () => {
  const m = mount();
  m.draw(both);
  expect([...m.host.querySelectorAll('[role="tab"]')].map((t) => t.textContent)).toEqual([
    "原理图",
    "PCB",
    "物料",
    "检查",
    "3D",
    "热图",
  ]);
  expect(m.open).not.toHaveBeenCalled();
  act(() => m.tab("3D")?.click());
  expect(m.open).toHaveBeenCalledExactlyOnceWith(A);
  const frame = m.host.querySelector("iframe");
  expect(frame?.getAttribute("sandbox")).toBe("allow-scripts");
  expect(m.host.textContent).toContain("这一页由插件「3D插件」画");
  act(() => m.tab("检查")?.click());
  act(() => m.tab("3D")?.click());
  expect(m.host.querySelector("iframe")).toBe(frame);
  expect(m.open).toHaveBeenCalledOnce();
  m.draw({ [B]: "热图" });
  expect(m.selected()).toBe("检查");
  expect(m.host.querySelector("iframe")).toBeNull();
});

it("做出了某页画得了的东西，或者在菜单里点了它，就翻过去；用户翻走以后不拽回来", () => {
  const m = mount();
  m.draw(both);
  expect(m.selected()).toBe("检查");
  const result: PageResult = { content: [], isError: false };
  m.draw(both, { shown: { pages: { [A]: result }, latest: A } });
  expect(m.selected()).toBe("3D");
  act(() => m.tab("物料")?.click());
  m.draw(both);
  expect(m.selected()).toBe("物料");
  m.draw(both, { shown: { pages: { [A]: { ...result } }, latest: A } });
  expect(m.selected()).toBe("3D");
  m.draw(both, { wanted: { uri: B } });
  expect(m.selected()).toBe("热图");
  act(() => m.tab("物料")?.click());
  m.draw(both, { wanted: { uri: B } });
  expect(m.selected()).toBe("热图");
});

it("打不开时说原因", () => {
  const m = mount();
  const desk = new PageDesk();
  m.draw(both, { pageLink: { desk, open: m.open, call: () => {} }, wanted: { uri: A } });
  act(() => void desk.deliver({ type: "page/opened", uri: A, error: "插件变了" }));
  expect(m.host.querySelector('[role="alert"]')?.textContent).toContain("打不开这一页：插件变了");
});
