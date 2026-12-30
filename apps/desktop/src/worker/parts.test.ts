import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import { expect, it } from "vitest";
import type { ServerMessage } from "../shared/agent-protocol";
import { PartsFeed } from "./parts";

const answer = (meta?: Record<string, unknown>, isError = false): HostToolResult => ({
  isError,
  text: "",
  ...(meta ? { meta } : {}),
});
const table = (parts: unknown) => answer({ "io.nexteda/parts": parts });
const edit = { "io.nexteda/filesChanged": ["board.eprj3"] };

it("哪个插件带了器件表都收下；看不懂的字段不收，太长的截断", async () => {
  const sent: ServerMessage[] = [];
  const feed = new PartsFeed((m) => sent.push(m));
  const results = [
    answer(),
    table({ R1: { model: " RC0402 ", supplierPart: "C1", value: 5 }, U1: "x", U2: null }),
    table([]),
  ];
  const host = feed.wrap({ callTool: async () => results.shift() } as unknown as HostMcpGateway);
  for (let i = 0; i < 3; i++) await host.callTool("any__tool", {});
  expect(sent).toEqual([
    { type: "parts", parts: { R1: { model: "RC0402", supplierPart: "C1" }, U1: {}, U2: {} } },
  ]);
  expect(feed.latest()).toEqual(sent[0]);
  feed.observe(table({ R1: { model: "长".repeat(999) } }));
  expect(feed.latest()?.parts.R1?.model).toHaveLength(200);
  feed.observe(table(Object.fromEntries(Array.from({ length: 20_001 }, (_, i) => [`R${i}`, {}]))));
  expect(Object.keys(feed.latest()?.parts ?? {})).toHaveLength(20_000);
});

it("读过之后工程又改过就标旧，只说一次；改失败、还没读过的不说；重新读过又是新的", () => {
  const sent: ServerMessage[] = [];
  const feed = new PartsFeed((m) => sent.push(m));
  feed.observe(answer(edit));
  expect(sent).toHaveLength(0);
  feed.observe(table({ R1: {} }));
  feed.observe(answer(edit, true));
  expect(sent).toHaveLength(1);
  feed.observe(answer(edit));
  feed.observe(answer(edit));
  expect(sent.slice(1)).toEqual([{ type: "parts", parts: { R1: {} }, edited: true }]);
  feed.observe(table({ R1: {} }));
  expect(feed.latest()).toEqual({ type: "parts", parts: { R1: {} } });
});
