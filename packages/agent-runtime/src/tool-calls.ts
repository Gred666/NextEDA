import type { AssistantMessage, ToolCallBlock, ToolSpec } from "./models/types.js";

/**
 * Give a call the real name when the model only got its case or punctuation wrong or put `functions.` before
 * it, and exactly one allowed tool fits. A name that exists as written is left alone, allowed or not. Any other
 * is kept in the characters vendors accept: the history is sent again with every request, and one name they
 * refuse would fail them all.
 */
export function repairToolNames(
  reply: AssistantMessage,
  allowed: ReadonlyMap<string, ToolSpec>,
  known: ReadonlySet<string>,
): void {
  for (const block of reply.blocks) {
    if (block.type !== "tool_call" || known.has(block.name)) continue;
    const written = block.name
      .replace(/^functions[./]/, "")
      .replace(/[^\w-]/g, "_")
      .slice(0, 64);
    const fits = [...allowed.keys()].filter((name) => name.toLowerCase() === written.toLowerCase());
    block.name = (fits.length === 1 && fits[0]) || written || "unnamed";
  }
}

/** What the model is told instead of running a call; undefined when the call may run. */
export function whyNotRun(
  call: ToolCallBlock,
  allowed: ReadonlyMap<string, ToolSpec>,
  known: ReadonlySet<string>,
  who: string,
): string | undefined {
  if (allowed.has(call.name)) return call.broken;
  if (known.has(call.name)) return `Tool "${call.name}" is not permitted for ${who}.`;
  return `Tool "${call.name}" does not exist. Closest tools: ${closest(call.name, [...allowed.keys()]).join(", ")}.`;
}

/** Up to five names like `name`: those containing it or contained in it first, then by edit distance. */
function closest(name: string, names: string[]): string[] {
  const wanted = name.toLowerCase();
  return names
    .map((candidate) => {
      const lower = candidate.toLowerCase();
      const apart = lower.includes(wanted) || wanted.includes(lower) ? 0 : 1;
      return { candidate, apart, distance: editDistance(wanted, lower) };
    })
    .sort((a, b) => a.apart - b.apart || a.distance - b.distance)
    .slice(0, 5)
    .map((entry) => entry.candidate);
}

function editDistance(a: string, b: string): number {
  let row = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const next = [i];
    for (let j = 1; j <= b.length; j++) {
      const swap = (row[j - 1] as number) + (a[i - 1] === b[j - 1] ? 0 : 1);
      next[j] = Math.min(swap, (row[j] as number) + 1, (next[j - 1] as number) + 1);
    }
    row = next;
  }
  return row[b.length] as number;
}
