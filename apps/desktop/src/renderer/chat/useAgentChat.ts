import { useCallback, useEffect, useReducer, useRef } from "react";
import type { PartQuery } from "../../shared/agent-protocol";
import { type AgentConnection, connectAgent } from "./agent-connection";
import { chatReducer, initialChatState } from "./chat-state";

/** 对话栏的全部状态和操作：连 Worker、发一轮、停止、重启 Worker */
export function useAgentChat() {
  const [state, dispatch] = useReducer(chatReducer, initialChatState);
  const connection = useRef<AgentConnection | null>(null);
  const activeTurnId = useRef<string | null>(null);
  activeTurnId.current = state.activeTurnId;

  useEffect(() => {
    const conn = connectAgent(window.nexteda.agent, window, {
      onState: (worker) => dispatch({ type: "worker", state: worker }),
      onMessages: (messages) => dispatch({ type: "server", messages, at: Date.now() }),
    });
    connection.current = conn;
    return () => {
      conn.dispose();
      connection.current = null;
    };
  }, []);

  const send = useCallback((text: string) => {
    const turnId = crypto.randomUUID();
    dispatch({ type: "send", turnId, text });
    connection.current?.send({ type: "turn/start", turnId, input: text });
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

  const recheckEda = useCallback(() => connection.current?.send({ type: "eda/recheck" }), []);
  const authorizePlugin = useCallback((pluginId: string) => {
    dispatch({ type: "authorize" });
    connection.current?.send({ type: "plugin/authorize", pluginId });
  }, []);

  const lookupPart = useCallback(
    (query: PartQuery) => connection.current?.send({ type: "experience/query", ...query }),
    [],
  );

  const forgetStage = useCallback(() => dispatch({ type: "forget-stage" }), []);
  const forgetTalk = useCallback(() => dispatch({ type: "forget-talk" }), []);

  const restart = useCallback(() => {
    void window.nexteda.agent.restart();
  }, []);

  return {
    state,
    send,
    cancel,
    restart,
    decide,
    recheckEda,
    authorizePlugin,
    forgetStage,
    forgetTalk,
    lookupPart,
  };
}
