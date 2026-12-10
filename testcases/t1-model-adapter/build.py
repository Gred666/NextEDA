#!/usr/bin/env python3
"""生成 cases/*.json：样例脚本 + 参考序列化器（只用来产出期望出站请求）。

参考序列化器不是推荐实现，也不是裁判；裁判是 check.py。这里只把一段中立的多轮
对话脚本，按三家各自的格式展开成「各家的模拟响应」和「期望出站请求」。

    python -I build.py            # 重新生成 cases/
    python -I build.py --check    # 只核对已提交的 cases/ 与脚本一致（确定性）
"""

import importlib.util
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("t1_check", HERE / "check.py")
check = importlib.util.module_from_spec(spec)
sys.modules["t1_check"] = check
spec.loader.exec_module(check)

PROVIDERS = check.PROVIDERS
MODEL = {"anthropic": "SYNTH-ANTHROPIC-MODEL", "openai": "SYNTH-OPENAI-MODEL", "gemini": "SYNTH-GEMINI-MODEL"}
SYSTEM = "SYNTHETIC FIXTURE. You are a test double of the NextEDA design agent."
PLACEHOLDER = "skip_thought_signature_validator"
ROT1 = {"anthropic": "openai", "openai": "gemini", "gemini": "anthropic"}
ROT2 = {"anthropic": "gemini", "openai": "anthropic", "gemini": "openai"}


def obj(**props):
    return {"type": "object", "properties": {k: {"type": v} for k, v in props.items()}, "required": list(props)}


TOOLS = {
    "get_netlist": ("Read the netlist of one schematic sheet.", obj(sheet="string")),
    "run_drc": ("Run the design rule check on a board.", obj(board="string", ruleset="string")),
    "place_part": ("Place a part on the board.", obj(ref="string", x_mm="number", y_mm="number", layer="string")),
    "capture_view": ("Capture a screenshot of an editor view.", obj(view="string")),
    "read_datasheet_page": ("Read one datasheet page.", obj(part="string", page="integer")),
}


# ---------- 脚本 DSL（与厂商无关） ----------


def U(*items):
    return {"role": "user", "items": list(items)}


def R(*results):
    return {"role": "results", "results": list(results)}


def A(*items, by="T", effort=None):
    return {"role": "assistant", "items": list(items), "by": by, "effort": effort}


def Img(asset):
    return ("img", asset)


def Th(text="", kind="thinking"):
    return ("think", text, kind)


def Tx(text):
    return ("text", text)


def Ca(label, name, args):
    return ("call", label, name, args)


def Long(seed, chars):
    return {"$text": {"seed": seed, "chars": chars, "sha256": check.hashlib.sha256(check.synth_text(seed, chars).encode()).hexdigest()}}


# ---------- 脚本 -> 中立历史 ----------


def tag(cid):
    return cid.replace("-", "_")


def payload(org, cid, mi, bi, text, kind):
    at = f"{cid}-m{mi:02d}-b{bi:02d}"
    if org == "anthropic":
        if kind == "redacted":
            return {"kind": "redacted_thinking", "data": f"SYNTH-ANT-REDACTED-{at}"}
        return {"kind": "thinking", "thinking": "" if kind == "omitted" else text, "signature": f"SYNTH-ANT-SIG-{at}"}
    summary = [{"type": "summary_text", "text": text}] if text and kind == "thinking" else []
    return {"kind": "reasoning", "id": f"rs_SYNTH_{tag(cid)}_m{mi:02d}_b{bi:02d}", "summary": summary, "encrypted_content": f"SYNTH-OAI-ENC-{at}"}


def instantiate(cid, script, track, rotation):
    origin = {"T": track, "F": rotation[track]}
    origin["F2"] = rotation[origin["F"]]
    hist, calls = [], {}
    for mi, s in enumerate(script):
        if s["role"] == "user":
            blocks = [{"type": "image", "media_type": "image/png", "asset": it[1]} if isinstance(it, tuple) else {"type": "text", "text": it} for it in s["items"]]
            hist.append({"role": "user", "blocks": blocks})
        elif s["role"] == "results":
            blocks = []
            for label, text, *opt in s["results"]:
                opt = opt[0] if opt else {}
                call_id, name = calls[label]
                inner = [{"type": "text", "text": text}] if text != "" else []
                if opt.get("img"):
                    inner.append({"type": "image", "media_type": "image/png", "asset": opt["img"]})
                blocks.append({"type": "tool_result", "call_id": call_id, "name": name, "is_error": bool(opt.get("error")), "blocks": inner})
            hist.append({"role": "user", "blocks": blocks})
        else:
            org, blocks = origin[s["by"]], []
            for bi, it in enumerate(s["items"]):
                if it[0] == "think" and org != "gemini":
                    blocks.append({"type": "thinking", "payload": payload(org, cid, mi, bi, it[1], it[2])})
                elif it[0] == "text":
                    blocks.append({"type": "text", "text": it[1]})
                elif it[0] == "call":
                    prefix = {"anthropic": "toolu_SYNTH_", "openai": "call_SYNTH_", "gemini": "gcall-SYNTH-"}[org]
                    call_id = f"{prefix}{tag(cid)}_{it[1]}"
                    calls[it[1]] = (call_id, it[2])
                    block = {"type": "tool_call", "id": call_id, "name": it[2], "arguments": it[3]}
                    if org == "openai":
                        block["native"] = {"item_id": f"fc_SYNTH_{tag(cid)}_{it[1]}"}
                    blocks.append(block)
            if org == "gemini" and any(it[0] == "think" for it in s["items"]):
                carriers = [b for b in blocks if b["type"] == "tool_call"] or [b for b in blocks if b["type"] == "text"][-1:]
                carriers[0]["sig"] = f"SYNTH-GEM-SIG-{cid}-m{mi:02d}"
            hist.append({"role": "assistant", "origin": org, "blocks": blocks})
    return hist


# ---------- 参考序列化器：中立历史 -> 各家请求 / 模拟响应 ----------


def img_marker(asset, data_url=False):
    return {"$png": asset, "data_url": True} if data_url else {"$png": asset}


def a_content(m):
    own, out = m["origin"] == "anthropic", []
    for b in m["blocks"]:
        if b["type"] == "thinking":
            if own:
                p = b["payload"]
                out.append({"type": "thinking", "thinking": p["thinking"], "signature": p["signature"]} if p["kind"] == "thinking" else {"type": "redacted_thinking", "data": p["data"]})
        elif b["type"] == "text":
            out.append({"type": "text", "text": b["text"]})
        else:
            out.append({"type": "tool_use", "id": b["id"], "name": b["name"], "input": b["arguments"]})
    return out


def o_items(m):
    own, out = m["origin"] == "openai", []
    for b in m["blocks"]:
        if b["type"] == "thinking":
            if own:
                p = b["payload"]
                out.append({"type": "reasoning", "id": p["id"], "summary": p["summary"], "encrypted_content": p["encrypted_content"]})
        elif b["type"] == "text":
            out.append({"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": b["text"], "annotations": []}]})
        else:
            item = {"type": "function_call", "call_id": b["id"], "name": b["name"], "arguments": json.dumps(b["arguments"], ensure_ascii=False)}
            if own and b.get("native"):
                item["id"] = b["native"]["item_id"]
            out.append(item)
    return out


def g_parts(m):
    own, out, first_call = m["origin"] == "gemini", [], True
    for b in m["blocks"]:
        if b["type"] == "text":
            part = {"text": b["text"]}
        elif b["type"] == "tool_call":
            part = {"functionCall": {"id": b["id"], "name": b["name"], "args": b["arguments"]}}
        else:
            continue
        if own and b.get("sig"):
            part["thoughtSignature"] = b["sig"]
        elif b["type"] == "tool_call" and first_call:
            part["thoughtSignature"] = PLACEHOLDER
        first_call = first_call and b["type"] != "tool_call"
        out.append(part)
    return out


def gemini_result(text, is_error):
    if isinstance(text, str):
        try:
            loaded = json.loads(text)
        except ValueError:
            loaded = None
        if isinstance(loaded, dict | list):
            return {"result": loaded}
    return {"error": text} if is_error else {"result": text}


def enc_user(m, p):
    body = lambda r: next((x["text"] for x in r["blocks"] if x["type"] == "text"), "")  # noqa: E731
    results = [b for b in m["blocks"] if b["type"] == "tool_result"]
    others = [b for b in m["blocks"] if b["type"] != "tool_result"]
    if p == "anthropic":
        content = []
        for r in results:
            inner = [{"type": "text", "text": x["text"]} if x["type"] == "text" else {"type": "image", "source": {"type": "base64", "media_type": x["media_type"], "data": img_marker(x["asset"])}} for x in r["blocks"]]
            block = {"type": "tool_result", "tool_use_id": r["call_id"]}
            if inner:
                block["content"] = inner[0]["text"] if len(inner) == 1 and inner[0]["type"] == "text" else inner
            if r["is_error"]:
                block["is_error"] = True
            content.append(block)
        for b in others:
            content.append({"type": "text", "text": b["text"]} if b["type"] == "text" else {"type": "image", "source": {"type": "base64", "media_type": b["media_type"], "data": img_marker(b["asset"])}})
        return [{"role": "user", "content": content}]
    if p == "openai":
        items, hoisted = [], []
        for r in results:
            items.append({"type": "function_call_output", "call_id": r["call_id"], "output": body(r)})
            hoisted += [{"type": "input_image", "image_url": img_marker(x["asset"], True), "detail": "auto"} for x in r["blocks"] if x["type"] == "image"]
        if hoisted:
            items.append({"type": "message", "role": "user", "content": hoisted})
        if others:
            parts = [{"type": "input_text", "text": b["text"]} if b["type"] == "text" else {"type": "input_image", "image_url": img_marker(b["asset"], True), "detail": "auto"} for b in others]
            items.append({"type": "message", "role": "user", "content": parts})
        return items
    parts = []
    for r in results:
        parts.append({"functionResponse": {"id": r["call_id"], "name": r["name"], "response": gemini_result(body(r), r["is_error"])}})
    for r in results:
        parts += [{"inlineData": {"mimeType": x["media_type"], "data": img_marker(x["asset"])}} for x in r["blocks"] if x["type"] == "image"]
    for b in others:
        parts.append({"text": b["text"]} if b["type"] == "text" else {"inlineData": {"mimeType": b["media_type"], "data": img_marker(b["asset"])}})
    return [{"role": "user", "parts": parts}]


def encode(case, history, target):
    p, items = target["provider"], []
    for m in history:
        if m["role"] == "user":
            items += enc_user(m, p)
        elif p == "anthropic":
            content = a_content(m)
            if content:
                items.append({"role": "assistant", "content": content})
        elif p == "openai":
            items += o_items(m)
        else:
            parts = g_parts(m)
            if parts:
                items.append({"role": "model", "parts": parts})
    tools = case["tools"]
    if p == "anthropic":
        return {"model": target["model"], "max_tokens": 8192, "system": case["system"], "thinking": {"type": "adaptive"}, "output_config": {"effort": target["effort"]}, "tools": [{"name": t["name"], "description": t["description"], "input_schema": t["input_schema"]} for t in tools], "messages": items}
    if p == "openai":
        return {"model": target["model"], "store": False, "instructions": case["system"], "reasoning": {"effort": target["effort"], "summary": "auto"}, "tools": [{"type": "function", "name": t["name"], "description": t["description"], "parameters": t["input_schema"], "strict": False} for t in tools], "input": items}
    return {"systemInstruction": {"parts": [{"text": case["system"]}]}, "tools": [{"functionDeclarations": [{"name": t["name"], "description": t["description"], "parameters": t["input_schema"]} for t in tools]}], "generationConfig": {"thinkingConfig": {"thinkingLevel": target["effort"]}}, "contents": items}


def native(cid, mi, m, target):
    p = target["provider"]
    if p == "anthropic":
        stop = "tool_use" if any(b["type"] == "tool_call" for b in m["blocks"]) else "end_turn"
        return {"id": f"msg_SYNTH_{tag(cid)}_{mi:02d}", "type": "message", "role": "assistant", "model": target["model"], "content": a_content(m), "stop_reason": stop}
    if p == "openai":
        return {"id": f"resp_SYNTH_{tag(cid)}_{mi:02d}", "object": "response", "status": "completed", "model": target["model"], "output": o_items(m)}
    return {"candidates": [{"content": {"role": "model", "parts": g_parts(m)}, "finishReason": "STOP"}], "modelVersion": target["model"]}


# ---------- 组装一个样例 ----------


def build_case(cid, title, covers, notes, script, tools, assets=None, rotation=ROT1, checkpoints=None):
    assets = {name: {**spec, "sha256": check.hashlib.sha256(check.synth_png(**spec)).hexdigest()} for name, spec in (assets or {}).items()}
    case = {"format": check.FORMAT, "id": cid, "title": title, "covers": covers, "notes": notes, "system": SYSTEM, "tools": [{"name": n, "description": TOOLS[n][0], "input_schema": TOOLS[n][1]} for n in tools], "assets": assets, "tracks": {}}
    for p in PROVIDERS:
        hist = instantiate(cid, script, p, rotation)
        steps, prev, ordinal = [], None, 0
        for mi, s in enumerate(script):
            if s["role"] != "assistant" or s["by"] != "T":
                continue
            ordinal += 1
            if checkpoints and ordinal not in checkpoints:
                continue
            target = {"provider": p, "model": MODEL[p], "effort": s["effort"] or "medium"}
            if prev is None:
                cache = "n/a"
            else:
                cache = "expect-miss" if target["effort"] != prev["target"]["effort"] else "prefix-reuse"
            step = {"target": target, "cache": cache, "history": hist[:mi], "mock_response": native(cid, mi, hist[mi], target), "decoded": hist[mi], "expected_request": encode(case, hist[:mi], target)}
            steps.append(step)
            prev = step
        case["tracks"][p] = {"steps": steps}
    return case


# ---------- 样例 ----------

SHEET1 = '{"nets":[{"name":"VDD_3V3","pins":["U1.1","C1.1"]},{"name":"GND","pins":["U1.8","C1.2"]}]}'
SHEET2 = '{"nets":[{"name":"SPI_CLK","pins":["U2.3","J1.4"]}]}'


def cases():
    out = []
    out.append(
        build_case(
            "T1-02", "单次工具调用，带思考签名", ["C1", "C2", "C3", "A1", "A2", "O1", "O2", "O3", "G1", "G2"],
            "最小的工具往返：一次调用、一次结果、一句最终回答；两条 assistant 消息都带思考。",
            [
                U("读取 sheet1 的网表，告诉我 U1 的电源网络名。"),
                A(Th("需要先读网表。"), Tx("我先读取 sheet1 的网表。"), Ca("c1", "get_netlist", {"sheet": "sheet1"})),
                R(("c1", SHEET1)),
                A(Th("U1.1 在 VDD_3V3 上。"), Tx("U1 的电源网络是 VDD_3V3。")),
            ],
            ["get_netlist"],
        )
    )
    out.append(
        build_case(
            "T1-03", "并行两个调用，结果同序回传", ["C1", "C2", "A1", "A2", "O1", "O2", "G1", "G2", "G3"],
            "同一条 assistant 消息里并行调用两次；Anthropic 的结果必须在同一条 user 消息里，Gemini 只有第一个 functionCall 带签名。",
            [
                U("同时读取 sheet1 和 sheet2 的网表。"),
                A(Th("两个读取互不依赖，并行调用。"), Ca("c1", "get_netlist", {"sheet": "sheet1"}), Ca("c2", "get_netlist", {"sheet": "sheet2"})),
                R(("c1", SHEET1), ("c2", SHEET2)),
                A(Th("合并两张表。"), Tx("sheet1 有 VDD_3V3 与 GND，sheet2 有 SPI_CLK。")),
            ],
            ["get_netlist"],
        )
    )
    out.append(
        build_case(
            "T1-04", "思考与工具调用交替（三轮循环）", ["C1", "C2", "C3", "A1", "A2", "O1", "O2", "G1", "G2"],
            "同一个用户轮次里循环三次「思考、调用、结果」；每条 assistant 消息各有一个签名，回放时多个签名按各自位置出现，不能合并、串位。",
            [
                U("读 sheet1 网表，对 main 板跑 DRC，没问题就放置 C2。"),
                A(Th("先读网表。"), Tx("读取网表。"), Ca("c1", "get_netlist", {"sheet": "sheet1"})),
                R(("c1", SHEET1)),
                A(Th("网表正常，跑 DRC。"), Ca("c2", "run_drc", {"board": "main", "ruleset": "jlc-standard"})),
                R(("c2", '{"violations":[]}')),
                A(Th("DRC 干净，放置 C2。"), Ca("c3", "place_part", {"ref": "C2", "x_mm": 12.0, "y_mm": 4.25, "layer": "F.Cu"})),
                R(("c3", '{"placed":"C2"}')),
                A(Th("完成。"), Tx("网表正常，DRC 通过，C2 已放置。")),
            ],
            ["get_netlist", "run_drc", "place_part"],
        )
    )
    out.append(
        build_case(
            "T1-07", "不透明思考：redacted 与内容为空的思考", ["A1", "O1", "G1", "C2"],
            "Anthropic 的 redacted_thinking 与 thinking 为空但带签名的块（display=omitted）、OpenAI 无摘要的 reasoning 项，都只能原样回放，不能因为「没有可读内容」而丢弃。",
            [
                U("检查 U1 附近去耦电容是否齐全。"),
                A(Th("", "redacted"), Th("", "omitted"), Ca("c1", "run_drc", {"board": "main", "ruleset": "jlc-standard"})),
                R(("c1", '{"violations":[]}')),
                A(Th("", "omitted"), Tx("DRC 没有报告违规。")),
            ],
            ["run_drc"],
        )
    )
    out.append(
        build_case(
            "T1-08", "截图输入，位置在文本之前", ["C4", "C2", "A1", "O1", "G1"],
            "用户消息里图片在文本之前；合成 PNG 48x32 灰度，字节由 check.py 确定性生成，哈希写在 assets 里。",
            [
                U(Img("shot-a"), "这是当前原理图截图，U1 的哪个脚连到 EN？"),
                A(Th("先放大确认。"), Tx("我再截一张局部确认。"), Ca("c1", "capture_view", {"view": "U1-zoom"})),
                R(("c1", "captured U1-zoom")),
                A(Th("图上 EN 接 U1 的第 3 脚。"), Tx("EN 接 U1 的第 3 脚。")),
            ],
            ["capture_view"],
            assets={"shot-a": {"width": 48, "height": 32, "seed": 1}},
        )
    )
    out.append(
        build_case(
            "T1-13", "中途换厂商：别家的思考不回放", ["C5", "C1", "C2", "C3", "A1", "A3", "O1", "G1", "G2"],
            "后备链在一次工具循环中途切到另一家：前一家的 assistant 消息只保留可见文本、调用和结果，思考与签名一律丢弃；"
            "目标是 Gemini 时，别家的第一个调用要补文档占位签名；目标是 Anthropic 时不得用 type=enabled。"
            "轨道的目标厂商取自 轨道名，历史来自轮换后的另一家（anthropic<-openai，openai<-gemini，gemini<-anthropic）。",
            [
                U("在 U1 旁放一颗去耦电容，再跑 DRC。"),
                A(Th("先放电容。"), Tx("先放置 C1。"), Ca("c1", "place_part", {"ref": "C1", "x_mm": 10.5, "y_mm": 4.25, "layer": "F.Cu"}), by="F"),
                R(("c1", '{"placed":"C1"}')),
                A(Th("放好了，接着跑 DRC。"), Ca("c2", "run_drc", {"board": "main", "ruleset": "jlc-standard"})),
                R(("c2", '{"violations":[]}')),
                A(Th("没有违规。"), Tx("C1 已放置，DRC 通过。")),
            ],
            ["place_part", "run_drc"],
        )
    )
    return out


def write(case_list, check_only):
    target_dir = HERE / "cases"
    target_dir.mkdir(exist_ok=True)
    bad = 0
    names = set()
    for c in case_list:
        path = target_dir / f"{c['id']}.json"
        names.add(path.name)
        text = json.dumps(c, ensure_ascii=False, indent=1) + "\n"
        if check_only:
            if not path.exists() or path.read_bytes().replace(b"\r\n", b"\n") != text.encode("utf-8"):
                print(f"与脚本不一致：{path.name}")
                bad += 1
        else:
            path.write_bytes(text.encode("utf-8"))
    stale = {p.name for p in target_dir.glob("T1-*.json")} - names
    for name in sorted(stale):
        print(f"cases/ 里有脚本里没有的文件：{name}")
        bad += 1
    print(f"{'核对' if check_only else '生成'} {len(case_list)} 个样例，{bad} 处不一致")
    return bad


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(1 if write(cases(), "--check" in sys.argv) else 0)
