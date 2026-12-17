import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { decodeProviderResponse, encodeProviderRequest } from "../src/models/codec.js";
import type {
  BuiltinProvider,
  NeutralMessage,
  ToolSpec,
  TurnTarget,
  UserBlock,
} from "../src/models/types.js";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, "../../..");
const T1_DIR = path.join(REPO_ROOT, "testcases", "t1-model-adapter");
const PYTHON_BIN = process.platform === "win32" ? "python" : "python3";

interface T1Step {
  target: TurnTarget;
  history: Array<Record<string, unknown>>;
  mock_response: Record<string, unknown>;
  decoded: Record<string, unknown>;
}

interface T1Case {
  id: string;
  system: string;
  tools: ToolSpec[];
  assets: Record<string, { width: number; height: number; seed: number; sha256: string }>;
  tracks: Record<BuiltinProvider, { steps: T1Step[] }>;
}

function loadExpandedT1Cases(): { cases: T1Case[]; pngBase64: Record<string, Record<string, string>> } {
  const py = [
    "import base64, json, sys",
    `sys.path.insert(0, ${JSON.stringify(T1_DIR)})`,
    "import check",
    "cases = check.load_cases()",
    "pngs = {}",
    "for c in cases:",
    "    pngs[c['id']] = {k: base64.b64encode(check.asset_png(v)).decode() for k, v in c.get('assets', {}).items()}",
    "print(json.dumps({'cases': cases, 'pngBase64': pngs}, ensure_ascii=True))",
  ].join("\n");

  const stdout = execFileSync(PYTHON_BIN, ["-I", "-c", py], {
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
  });
  return JSON.parse(stdout) as { cases: T1Case[]; pngBase64: Record<string, Record<string, string>> };
}

function normalizeHistory(
  rawHistory: Array<Record<string, unknown>>,
  casePngs: Record<string, string>,
): NeutralMessage[] {
  return rawHistory.map((msg) => {
    if (msg.role === "user") {
      const blocks = (msg.blocks as Array<Record<string, unknown>>).map((b): UserBlock => {
        if (b.type === "image") {
          const asset = String(b.asset ?? "");
          return {
            type: "image",
            media_type: String(b.media_type ?? "image/png"),
            data: typeof b.data === "string" ? b.data : (casePngs[asset] ?? ""),
          };
        }
        if (b.type === "tool_result") {
          return {
            type: "tool_result",
            call_id: String(b.call_id ?? ""),
            name: String(b.name ?? ""),
            is_error: Boolean(b.is_error),
            blocks: (b.blocks as Array<Record<string, unknown>>).map((child) =>
              child.type === "image"
                ? {
                    type: "image" as const,
                    media_type: String(child.media_type ?? "image/png"),
                    data:
                      typeof child.data === "string"
                        ? child.data
                        : (casePngs[String(child.asset ?? "")] ?? ""),
                  }
                : { type: "text" as const, text: String(child.text ?? "") },
            ),
          };
        }
        return { type: "text", text: String(b.text ?? "") };
      });
      return { role: "user", blocks };
    }
    return msg as unknown as NeutralMessage;
  });
}

describe("T1 multi-vendor model adapter invariants", () => {
  it("passes check.py verify across all 6 cases and all 3 providers (encode + decode)", () => {
    const { cases, pngBase64 } = loadExpandedT1Cases();
    expect(cases.length).toBeGreaterThanOrEqual(6);

    const outDir = mkdtempSync(path.join(os.tmpdir(), "nexteda-t1-verify-"));
    try {
      const providers: BuiltinProvider[] = ["anthropic", "openai", "gemini"];
      for (const tc of cases) {
        const casePngs = pngBase64[tc.id] ?? {};
        for (const provider of providers) {
          const steps = tc.tracks[provider].steps;
          const trackDir = path.join(outDir, tc.id, provider);
          mkdirSync(trackDir, { recursive: true });

          steps.forEach((step, idx) => {
            const k = idx + 1;
            const history = normalizeHistory(step.history, casePngs);
            const request = encodeProviderRequest(provider, {
              // T1 checks the adapters' own invariants; cache markers have their own tests and would
              // turn the system prompt into a block list.
              target: { ...step.target, promptCache: false },
              system: tc.system,
              tools: tc.tools,
              history,
            });
            writeFileSync(
              path.join(trackDir, `step-${k}.request.json`),
              JSON.stringify(request, null, 2),
              "utf8",
            );

            const decoded = decodeProviderResponse(provider, step.mock_response);
            writeFileSync(
              path.join(trackDir, `step-${k}.decoded.json`),
              JSON.stringify(decoded, null, 2),
              "utf8",
            );
          });
        }
      }

      const proc = spawnSync(
        PYTHON_BIN,
        ["-X", "utf8", "-I", path.join(T1_DIR, "check.py"), "verify", outDir],
        {
          encoding: "utf8",
        },
      );
      expect(proc.status, `${proc.stdout}\n${proc.stderr}`).toBe(0);
      expect(proc.stdout).toContain("0 处违反");
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });
});
