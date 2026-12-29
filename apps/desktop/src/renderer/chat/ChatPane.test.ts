import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ChatPane } from "./ChatPane";
import { type ChatAction, chatReducer, initialChatState } from "./chat-state";

const status = (actions: ChatAction[]) => {
  const state = actions.reduce(chatReducer, initialChatState);
  const html = renderToStaticMarkup(
    createElement(ChatPane, {
      chat: { state } as Parameters<typeof ChatPane>[0]["chat"],
      keyMissing: false,
      model: null,
      onOpenSettings: () => {},
      solo: true,
      home: null,
    }),
  );
  return /aria-label="助手状态"[^>]*>(?:<[^>]+>)*([^<]+)/.exec(html)?.[1];
};

describe("助手状态", () => {
  const ready = { type: "worker", state: { phase: "ready", host: { state: "none" } } } as const;

  it("进程就绪了但还没接上，仍写正在启动；接上了才写就绪", () => {
    expect(status([ready])).toBe("正在启动");
    expect(status([ready, { type: "server", messages: [{ type: "hello", transcript: [] }] }])).toBe(
      "助手就绪",
    );
  });
});
