import { useCallback, useEffect, useMemo, useReducer, useRef } from "react";
import type { PageCall } from "../../shared/agent-protocol";
import { pasteOf } from "../../shared/paste";
import type { ShopAction } from "../../shared/plugin-shop";
import type { WorkflowAction } from "../../shared/workflows";
import { PageDesk } from "../page/page-bridge";
import { type AgentConnection, connectAgent } from "./agent-connection";
import { chatReducer, initialChatState } from "./chat-state";

/** 插件页面用的那一头：开页面、替页面问助手进程、收回答 */
export interface PageLink {
  desk: PageDesk;
  open(uri: string): void;
  call(call: PageCall): void;
}

/** 对话栏的全部状态和操作：连 Worker、发一轮、停止、重启 Worker */
export function useAgentChat() {
  const [state, dispatch] = useReducer(chatReducer, initialChatState);
  const connection = useRef<AgentConnection | null>(null);
  const activeTurnId = useRef<string | null>(null);
  activeTurnId.current = state.activeTurnId;

  const pageLink = useMemo<PageLink>(
    () => ({
      desk: new PageDesk(),
      open: (uri) => connection.current?.send({ type: "page/open", uri }),
      call: (call) => connection.current?.send({ type: "page/call", ...call }),
    }),
    [],
  );

  useEffect(() => {
    const conn = connectAgent(window.nexteda.agent, window, {
      onState: (worker) => dispatch({ type: "worker", state: worker }),
      onMessages: (all) => {
        const messages = all.filter((message) => !pageLink.desk.deliver(message));
        if (messages.length > 0) dispatch({ type: "server", messages, at: Date.now() });
      },
    });
    connection.current = conn;
    return () => {
      conn.dispose();
      connection.current = null;
    };
  }, [pageLink]);

  const send = useCallback((text: string, pastes: string[] = []) => {
    const turnId = crypto.randomUUID();
    dispatch({ type: "send", turnId, text, pastes: pastes.map(pasteOf) });
    connection.current?.send({
      type: "turn/start",
      turnId,
      input: text,
      ...(pastes.length > 0 ? { pastes } : {}),
    });
  }, []);

  const cancel = useCallback(() => {
    const turnId = activeTurnId.current;
    if (!turnId) return;
    dispatch({ type: "cancel" });
    connection.current?.send({ type: "turn/cancel", turnId });
  }, []);

  const decide = useCallback((id: string, approved: boolean) => {
    dispatch({ type: "decide", id, approved });
    connection.current?.send({ type: "decision/answer", id, approved });
  }, []);

  const authorizePlugin = useCallback((pluginId: string) => {
    dispatch({ type: "authorize" });
    connection.current?.send({ type: "plugin/authorize", pluginId });
  }, []);

  const shop = useCallback((action: ShopAction) => connection.current?.send({ type: "shop/do", action }), []);
  const flow = useCallback(
    (action: WorkflowAction) => connection.current?.send({ type: "workflow/do", action }),
    [],
  );
  const answerShop = useCallback(
    (id: string, approved: boolean) => connection.current?.send({ type: "shop/answer", id, approved }),
    [],
  );

  const forgetProject = useCallback((chat: boolean) => dispatch({ type: "forget-project", chat }), []);

  const restart = useCallback(() => {
    void window.nexteda.agent.restart();
  }, []);

  return {
    state,
    send,
    cancel,
    restart,
    decide,
    authorizePlugin,
    shop,
    flow,
    answerShop,
    forgetProject,
    pageLink,
  };
}
