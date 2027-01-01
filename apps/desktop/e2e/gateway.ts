// 本机假的 Anthropic 网关：说真的 SSE 协议，官方 SDK 照常往返。按最后一句用户话的内容决定怎么回：
//   含「欠费」或密钥为 bad-key：回错误；含「忙」：头两次回 529，含「一直忙」每次都回；含「写很长」：写到一半撞输出上限，请它接着写时写完；含「慢」：每 40 ms 吐一个字，吐不完，用来测中途取消；其余：回「收到：」加原话，分三段吐。
import { once } from "node:events";
import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";

export interface Gateway {
  url: string;
  /** 收到的请求（解析过的 JSON 体） */
  requests: {
    apiKey: string | undefined;
    body: { messages: { role: string; content: unknown }[]; system?: unknown };
  }[];
  /** 慢回复里，客户端中途断开的次数 */
  aborted: () => number;
  close(): Promise<void>;
}

/** SDK 把密钥放在 x-api-key 或 Authorization: Bearer，两种都收 */
function credentialOf(req: IncomingMessage): string | undefined {
  const key = req.headers["x-api-key"];
  if (typeof key === "string") return key;
  return req.headers.authorization?.replace(/^Bearer /i, "");
}

const sse = (event: string, data: object) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;

function lastUserText(body: Gateway["requests"][number]["body"]): string {
  const last = [...body.messages].reverse().find((m) => m.role === "user");
  const content = last?.content;
  if (typeof content === "string") return content;
  // 项目文档改了，运行时会在同一条消息后面另附一段说明；那不是用户说的
  return Array.isArray(content)
    ? content
        .map((b: { type?: string; text?: string }) => (b.type === "text" ? (b.text ?? "") : ""))
        .filter((text) => !text.startsWith("[contract_update "))
        .join("")
    : "";
}

type Body = Gateway["requests"][number]["body"];

/** 话里含「Markdown」时回这一段：表格、代码块、列表、https 链接，以及一堆不该生效的东西 */
export const MARKDOWN_REPLY = [
  "## 选型结论\n\n",
  "推荐 **STM32G0** 系列，理由：\n\n- 价格低\n- 引脚少\n\n",
  "| 器件 | 阻值 |\n|---|---|\n| R1 | 10k |\n| R2 | 4.7k |\n\n",
  "```c\nint pull_up = 10000; // <b>不是标签</b>\n```\n\n",
  "手册见 [官网](https://example.com/datasheet.pdf)，别点 [坏链接](javascript:window.__pwned=1)。\n\n",
  '<img src=x onerror="window.__pwned=1"> ![图](http://tracker.example/x.png)',
];

/** 最后一条是工具结果时，把结果文字取出来（工具往返的第二个请求） */
function toolResultText(body: Body): string | undefined {
  const last = body.messages.at(-1);
  if (last?.role !== "user" || !Array.isArray(last.content)) return undefined;
  const results = last.content.filter((b: { type?: string }) => b.type === "tool_result");
  if (results.length === 0) return undefined;
  return results
    .map((r: { content?: unknown }) =>
      Array.isArray(r.content)
        ? r.content.map((c: { text?: string }) => c.text ?? "").join("")
        : String(r.content ?? ""),
    )
    .join("\n");
}

/** 照剧本回话：返回一次工具调用，或一段文字。`done` 是这句话之后已经回来了几个工具结果 */
export type Script = (
  said: string,
  done: number,
) => { tool: string; input: object; say?: string } | { say: string } | undefined;

/** 最后一句用户说的话，以及它之后回来的工具结果个数 */
function lastSaid(body: Body): { said: string; done: number } {
  let done = 0;
  for (const m of [...body.messages].reverse()) {
    if (m.role !== "user") continue;
    const blocks = Array.isArray(m.content) ? (m.content as { type?: string; text?: string }[]) : [];
    const results = blocks.filter((b) => b.type === "tool_result").length;
    if (results > 0) {
      done += results;
      continue;
    }
    return {
      said: typeof m.content === "string" ? m.content : blocks.map((b) => b.text ?? "").join(""),
      done,
    };
  }
  return { said: "", done };
}

export async function startGateway(script?: Script): Promise<Gateway> {
  const requests: Gateway["requests"] = [];
  let aborted = 0;
  const server: Server = createServer((req: IncomingMessage, res) => {
    let raw = "";
    req.setEncoding("utf8");
    req.on("data", (chunk) => {
      raw += chunk;
    });
    req.on("end", async () => {
      // 读窗口的请求（#238）：`/models` 列出一个报 4096 窗口的模型；Ollama 的原生接口这里没有。都不记进 requests
      const path = new URL(req.url ?? "/", "http://gateway").pathname;
      if (req.method === "GET" && path.endsWith("/models")) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify({ data: [{ id: "test-model" }, { id: "listed-4k", context_length: 4096 }] }));
        return;
      }
      if (path.startsWith("/api/")) {
        res.writeHead(404).end();
        return;
      }
      const body = JSON.parse(raw || "{}");
      requests.push({ apiKey: credentialOf(req), body });
      // 错误回复：密钥是 bad-key 回 401；话里有「欠费」回余额不足的 400（Anthropic 的写法）
      const failure =
        req.headers["x-api-key"] === "bad-key" || req.headers.authorization === "Bearer bad-key"
          ? { status: 401, type: "authentication_error", message: "invalid x-api-key" }
          : lastUserText(body).includes("欠费")
            ? {
                status: 400,
                type: "invalid_request_error",
                message: "Your credit balance is too low to access the API",
              }
            : lastUserText(body).includes("一直忙") ||
                (lastUserText(body).includes("忙") && requests.length <= 2)
              ? { status: 529, type: "overloaded_error", message: "Overloaded" }
              : undefined;
      if (failure) {
        res.writeHead(failure.status, { "content-type": "application/json" });
        res.end(JSON.stringify({ type: "error", error: { type: failure.type, message: failure.message } }));
        return;
      }
      // 「工具 <名字> <JSON 参数>」：回一次工具调用；工具结果回来的下一个请求：把结果念一遍。有剧本就按剧本
      const { said, done } = lastSaid(body);
      const scripted = script?.(said, done);
      const asked = /^工具 (\S+) (\{[\s\S]*\})$/.exec(lastUserText(body).trim());
      const toolCall =
        scripted && "tool" in scripted ? [said, scripted.tool, JSON.stringify(scripted.input)] : asked;
      const toolResult = scripted ? undefined : toolResultText(body);
      const slow = lastUserText(body).includes("慢");
      const goesOn = lastUserText(body).includes("cut off by the output limit");
      const cut = !goesOn && lastUserText(body).includes("写很长");
      let closed = false;
      res.on("close", () => {
        if (!res.writableEnded) {
          closed = true;
          if (slow) aborted++;
        }
      });
      // 子 Agent 的请求不是流式的：回一整条消息
      if (body.stream !== true) {
        // 慢的那种和流式的一样要二十多秒，中途断开就不回了
        if (slow && !scripted)
          await Promise.race([once(res, "close"), new Promise((r) => setTimeout(r, 24_000))]);
        if (closed) return;
        const callsTool = toolCall && toolResult === undefined;
        res.writeHead(200, { "content-type": "application/json" });
        res.end(
          JSON.stringify({
            id: "msg_1",
            type: "message",
            role: "assistant",
            model: "gateway-test",
            content: callsTool
              ? [
                  {
                    type: "tool_use",
                    id: `toolu_n${requests.length}`,
                    name: toolCall[1],
                    input: JSON.parse(toolCall[2] ?? "{}"),
                  },
                ]
              : [{ type: "text", text: scripted?.say ?? `收到：${toolResult ?? lastUserText(body)}。` }],
            stop_reason: callsTool ? "tool_use" : "end_turn",
            stop_sequence: null,
            usage: { input_tokens: 10, output_tokens: 5 },
          }),
        );
        return;
      }
      res.writeHead(200, { "content-type": "text/event-stream" });
      res.write(
        sse("message_start", {
          type: "message_start",
          message: {
            id: "msg_1",
            type: "message",
            role: "assistant",
            model: "gateway-test",
            content: [],
            stop_reason: null,
            stop_sequence: null,
            usage: { input_tokens: 10, output_tokens: 1 },
          },
        }),
      );
      res.write(
        sse("content_block_start", {
          type: "content_block_start",
          index: 0,
          content_block: { type: "text", text: "" },
        }),
      );
      if (toolCall && toolResult === undefined) {
        const preface = scripted && "say" in scripted ? scripted.say : undefined;
        res.write(
          (preface
            ? sse("content_block_delta", {
                type: "content_block_delta",
                index: 0,
                delta: { type: "text_delta", text: preface },
              })
            : "") +
            sse("content_block_stop", { type: "content_block_stop", index: 0 }) +
            sse("content_block_start", {
              type: "content_block_start",
              index: 1,
              content_block: {
                type: "tool_use",
                id: scripted ? `toolu_s${requests.length}` : "toolu_e2e",
                name: toolCall[1],
                input: {},
              },
            }) +
            sse("content_block_delta", {
              type: "content_block_delta",
              index: 1,
              delta: { type: "input_json_delta", partial_json: toolCall[2] },
            }) +
            sse("content_block_stop", { type: "content_block_stop", index: 1 }) +
            sse("message_delta", {
              type: "message_delta",
              delta: { stop_reason: "tool_use", stop_sequence: null },
              usage: { output_tokens: 5 },
            }),
        );
        res.end(sse("message_stop", { type: "message_stop" }));
        return;
      }
      const pieces = scripted?.say
        ? [scripted.say]
        : cut || goesOn
          ? [cut ? "上拉电阻 R1 需要" : "改成 4.7 kΩ。"]
          : lastUserText(body).includes("Markdown")
            ? MARKDOWN_REPLY
            : slow
              ? Array.from({ length: 600 }, () => "字")
              : toolResult !== undefined
                ? ["工具结果：", toolResult.slice(0, 300)]
                : ["收到：", lastUserText(body), "。"];
      for (const text of pieces) {
        if (closed) return;
        res.write(
          sse("content_block_delta", {
            type: "content_block_delta",
            index: 0,
            delta: { type: "text_delta", text },
          }),
        );
        await new Promise((r) => setTimeout(r, slow ? 40 : 5));
      }
      res.write(sse("content_block_stop", { type: "content_block_stop", index: 0 }));
      res.write(
        sse("message_delta", {
          type: "message_delta",
          delta: { stop_reason: cut ? "max_tokens" : "end_turn", stop_sequence: null },
          usage: { output_tokens: 5 },
        }),
      );
      res.end(sse("message_stop", { type: "message_stop" }));
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as AddressInfo;
  return {
    url: `http://127.0.0.1:${port}`,
    requests,
    aborted: () => aborted,
    close: () =>
      new Promise((resolve) => {
        server.closeAllConnections();
        server.close(() => resolve());
      }),
  };
}
