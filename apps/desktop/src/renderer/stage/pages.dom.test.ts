// @vitest-environment jsdom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { BoardDrawing, BoardSnapshot, PageResult } from "../../shared/agent-protocol";
import type { Figure } from "../chat/chat-state";
import { PageDesk } from "../page/page-bridge";
import type { ProjectActions } from "../project/useProjectActions";
import { useSheetFocus } from "../sheet/focus";
import { Stage } from "./Stage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
beforeEach(() => {
  window.matchMedia = (() => ({ addEventListener() {}, removeEventListener() {} })) as never;
});
// 画板子是一帧一帧画的：不卸掉，测试环境拆了它还在画，就会报 `requestAnimationFrame` 没有定义
const roots: Root[] = [];
afterEach(() => {
  act(() => {
    for (const root of roots.splice(0)) root.unmount();
  });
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
  roots.push(root);
  const open = vi.fn();
  const pageLink = { desk: new PageDesk(), open, call: () => {} };
  const props = {
    figure: null as Figure | null,
    parts: null,
    drawing: null as BoardDrawing | null,
    offline: false,
    hasProject: false,
    actions: {} as ProjectActions,
    pageLink,
    wanted: null as { uri: string } | null,
    onAuthorize: vi.fn(),
    onDraw: undefined as (() => void) | undefined,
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

it("插件的页跟在自己的五页后面，点开才去取，翻走了留着，停用了就回到检查页", () => {
  const m = mount();
  m.draw(both);
  expect([...m.host.querySelectorAll('[role="tab"]')].map((t) => t.textContent)).toEqual([
    "原理图",
    "PCB",
    "外观",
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

it("重开项目：摆上次写进工程的原理图，不说改前改后；后来又改过的写明", () => {
  // jsdom 没有
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
    },
  );
  const m = mount();
  const after = { name: "x", mime: "image/png" as const, data: "AAAA" };
  const kept: Figure = { id: "kept", after, state: "approved", kept: true };
  m.draw(both, { figure: kept });
  expect(m.selected()).toBe("原理图");
  const panel = m.host.querySelector("#stage-panel-sch");
  expect(panel?.querySelector("figcaption")?.textContent).toBe("上次写进工程的原理图。");
  expect(panel?.querySelector('[role="group"]')?.getAttribute("aria-label")).toMatch(/^原理图。/);
  m.draw(both, { figure: { ...kept, edited: true } });
  expect(panel?.textContent).toContain("上次写进工程的原理图。之后工程又改过，这是改之前的样子。");

  // 上次的板子也在：不管谁先到，都停在 PCB 页
  const arrivals: Partial<Parameters<typeof m.draw>[1]>[] = [{ figure: kept }, { drawing: BOARD }];
  for (const order of [arrivals, arrivals.toReversed(), [{ figure: kept, drawing: BOARD }]]) {
    const again = mount();
    for (const arrived of order) again.draw(both, arrived);
    expect(again.selected()).toBe("PCB");
  }
});

const BOARD: BoardDrawing = { pcb: "<svg>1</svg>", top: "<svg>2</svg>", maskColorChosen: true };

it("画好了板子就翻到 PCB 页；正看着外观留在外观；有改动在等决定时不翻走；只是变旧了也不翻", () => {
  const m = mount();
  m.draw(both);
  m.draw(both, { drawing: BOARD });
  expect(m.selected()).toBe("PCB");
  act(() => m.tab("外观")?.click());
  m.draw(both, { drawing: { ...BOARD, pcb: "<svg>3</svg>" } });
  expect(m.selected()).toBe("外观");
  act(() => m.tab("检查")?.click());
  m.draw(both, { drawing: { ...BOARD, pcb: "<svg>3</svg>", edited: true } });
  expect(m.selected()).toBe("检查");
  const figure = { id: "d1", state: "pending" } as unknown as Figure;
  m.draw(both, { figure });
  expect(m.selected()).toBe("原理图");
  m.draw(both, { drawing: BOARD });
  expect(m.selected()).toBe("原理图");
  // 只画了外观
  m.draw(both, { figure: null, drawing: { top: "<svg>4</svg>", maskColorChosen: true } });
  expect(m.selected()).toBe("外观");
});

it("点了位号：开着的板子上有就不翻；没有再找原理图，都没有就不动板子以外的页", () => {
  const m = mount();
  m.draw(both, { drawing: BOARD });
  const { setRefs, show } = useSheetFocus.getState();
  const refer = (ref: string) => act(() => show([ref]));
  act(() => {
    setRefs("sheet", new Set(["U1", "R1"]));
    setRefs("board", new Set(["U1", "J1"]));
  });
  act(() => m.tab("PCB")?.click());
  refer("U1");
  expect(m.selected()).toBe("PCB");
  refer("R1");
  expect(m.selected()).toBe("原理图");
  act(() => m.tab("检查")?.click());
  refer("U1");
  expect(m.selected()).toBe("原理图");
  act(() => m.tab("检查")?.click());
  refer("J1");
  expect(m.selected()).toBe("PCB");
});

it("插件只画了成品两面、没有走线图：打开就是外观页，不停在空的 PCB 页", () => {
  const m = mount();
  m.draw(both, { drawing: { top: "<svg>1</svg>", maskColorChosen: true } });
  expect(m.selected()).toBe("外观");
});

it("没有板子的图：给一个让助手画的按钮；助手没空时不给", () => {
  const m = mount();
  const onDraw = vi.fn();
  m.draw(both, { onDraw });
  act(() => m.tab("外观")?.click());
  const ask = () =>
    [...m.host.querySelectorAll("button")].find(
      (b) => b.textContent === "让助手画出来" && !b.closest("[hidden]"),
    );
  act(() => ask()?.click());
  expect(onDraw).toHaveBeenCalledOnce();
  m.draw(both, { onDraw: undefined });
  expect(m.host.textContent).toContain("还没有外观图");
  expect(ask()).toBeUndefined();
});
