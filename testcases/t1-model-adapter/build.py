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
    return out + more_cases()


def more_cases():
    out = []
    out.append(
        build_case(
            "T1-01", "多轮对话，思考无工具", ["C2", "C3", "A1", "O1", "G1"],
            "没有工具的两轮对话：第一轮的思考签名在第二轮请求里仍要回放（官方对 Anthropic 是「推荐」，本样例集统一要求回放，理由见 README）。"
            "Gemini 的签名在最后一个文本 part 上。",
            [
                U("用一句话说明 LDO 的压差。"),
                A(Th("压差是输入输出电压的最小差值。"), Tx("压差是 LDO 能正常稳压所需的最小输入输出电压差。")),
                U("给一个 3.3V 输出的例子。"),
                A(Th("取常见的 1V 压差。"), Tx("例如压差 1V 时，输入至少要 4.3V 才能稳定输出 3.3V。")),
            ],
            [],
        )
    )
    out.append(
        build_case(
            "T1-05", "三路并行后再串行", ["C1", "C2", "A2", "O2", "G1", "G2", "G3"],
            "一步并行三个调用，下一步再一个串行调用；检查三份结果的先后、每步各自的签名位置。",
            [
                U("读三张图纸的网表，再对 main 板跑 DRC。"),
                A(Th("三张图纸并行读。"), Ca("a", "get_netlist", {"sheet": "sheet1"}), Ca("b", "get_netlist", {"sheet": "sheet2"}), Ca("c", "get_netlist", {"sheet": "sheet3"})),
                R(("a", SHEET1), ("b", SHEET2), ("c", '{"nets":[]}')),
                A(Th("网表读完，跑 DRC。"), Ca("d", "run_drc", {"board": "main", "ruleset": "jlc-standard"})),
                R(("d", '{"violations":[{"id":"clearance","at":[12.5,3.0]}]}')),
                A(Th("有一处间距违规。"), Tx("sheet3 为空；DRC 报告一处间距违规，位于 (12.5, 3.0)。")),
            ],
            ["get_netlist", "run_drc"],
        )
    )
    out.append(
        build_case(
            "T1-06", "工具报错与重试", ["C1", "C2", "A1", "A2", "O2", "G1"],
            "第一次调用失败：Anthropic 用 is_error=true，OpenAI 与 Gemini 官方文档没有错误标记（未验证），只要求错误文本原样进入结果；失败调用及其思考仍要回放，重试用新的调用 id。",
            [
                U("对 main 板跑 DRC，规则集用 jlc-2layer。"),
                A(Th("按用户给的规则集跑。"), Ca("c1", "run_drc", {"board": "main", "ruleset": "jlc-2layer"})),
                R(("c1", "ERROR: ruleset not found: jlc-2layer", {"error": True})),
                A(Th("规则集名不对，改用标准规则集。"), Tx("规则集 jlc-2layer 不存在，改用 jlc-standard 重试。"), Ca("c2", "run_drc", {"board": "main", "ruleset": "jlc-standard"})),
                R(("c2", '{"violations":[]}')),
                A(Th("通过。"), Tx("用 jlc-standard 跑过，没有违规。")),
            ],
            ["run_drc"],
        )
    )
    out.append(
        build_case(
            "T1-09", "工具返回截图", ["C4", "C1", "C2", "A1", "O1", "G1"],
            "工具结果里带一张图：Anthropic 官方支持 tool_result 内含 image；OpenAI function_call_output 与 Gemini functionResponse 里的图片格式官方文档没读到（未验证），"
            "所以只断言图片字节出现在对应结果之后、下一条 assistant 之前，嵌在结果里或提到紧随的 user 内容里都算对。",
            [
                U("看一下当前 PCB 顶层。"),
                A(Th("截图看看。"), Ca("c1", "capture_view", {"view": "pcb-top"})),
                R(("c1", "captured pcb-top", {"img": "shot-b"})),
                A(Th("顶层还有飞线。"), Tx("顶层还有 3 处未布线的飞线。")),
            ],
            ["capture_view"],
            assets={"shot-b": {"width": 48, "height": 32, "seed": 2}},
        )
    )
    out.append(
        build_case(
            "T1-10", "多轮多张截图，图文交错", ["C4", "C2", "C3", "A1", "O1", "G1"],
            "三轮里共三张图：旧图必须留在原位置、字节不变；第三轮图文交错（图、文、图）。",
            [
                U(Img("shot-a"), "这是 v1。"),
                A(Th("收到 v1。"), Tx("v1 已收到。")),
                U("v2 如下：", Img("shot-b"), "还有 v3：", Img("shot-c")),
                A(Th("对比三个版本。"), Tx("v2 比 v1 多了去耦电容。")),
                U("哪一版的电源走线最短？"),
                A(Th("看 v3。"), Tx("v3。")),
            ],
            [],
            assets={"shot-a": {"width": 48, "height": 32, "seed": 1}, "shot-b": {"width": 48, "height": 32, "seed": 2}, "shot-c": {"width": 48, "height": 32, "seed": 3}},
        )
    )
    out.append(
        build_case(
            "T1-11", "长上下文：12 万字符的元件清单", ["C2", "C3", "A1", "O1", "G1"],
            "首条用户消息带 12 万字符的确定性文本（不提交文件，用 {\"$text\"} 标记加哈希），工具结果带 3 万字符；任何截断、改写、换行归一化都会被抓到。",
            [
                U(Long(11, 120000), "上面是元件清单。找出 net=GND 的第一行所在位置，用 read_datasheet_page 查 U1 第 3 页。"),
                A(Th("先查数据手册。"), Ca("c1", "read_datasheet_page", {"part": "U1", "page": 3})),
                R(("c1", Long(12, 30000))),
                A(Th("读完了。"), Tx("已查阅。")),
            ],
            ["read_datasheet_page"],
        )
    )
    loop = [U("依次放置 C1 到 C30。")]
    for i in range(30):
        loop.append(A(Th(f"放置 C{i + 1}。"), Ca(f"c{i}", "place_part", {"ref": f"C{i + 1}", "x_mm": i * 2.5, "y_mm": 10.0, "layer": "F.Cu"})))
        loop.append(R((f"c{i}", f'{{"placed":"C{i + 1}"}}')))
    loop.append(A(Th("全部放完。"), Tx("C1 到 C30 已全部放置。")))
    out.append(
        build_case(
            "T1-12", "长上下文：同一轮里 30 次串行调用", ["C1", "C2", "C3", "A1", "A2", "O1", "O2", "G1", "G2"],
            "一个用户轮次里 30 次「思考、调用、结果」；只在第 1、16、31 条 assistant 消息处取检查点（避免夹具体积平方增长），后一检查点必须在前一检查点的请求上只追加。",
            loop,
            ["place_part"],
            checkpoints={1, 16, 31},
        )
    )
    out.append(
        build_case(
            "T1-14", "中途换厂商（另一个方向），并含并行调用", ["C5", "C1", "C2", "C3", "A3", "G1", "G2", "G3"],
            "与 T1-13 反向轮换（anthropic<-gemini，openai<-anthropic，gemini<-openai）；别家先后做了一次串行和一次并行，目标接手后再开新一轮。",
            [
                U("读 sheet1、sheet2，再检查一遍。"),
                A(Th("先读 sheet1。"), Ca("c1", "get_netlist", {"sheet": "sheet1"}), by="F"),
                R(("c1", SHEET1)),
                A(Th("再并行读 sheet2 与 sheet3。"), Ca("c2", "get_netlist", {"sheet": "sheet2"}), Ca("c3", "get_netlist", {"sheet": "sheet3"}), by="F"),
                R(("c2", SHEET2), ("c3", '{"nets":[]}')),
                A(Th("信息够了。"), Tx("三张图纸都读完了。")),
                U("再对 main 板跑一次 DRC。"),
                A(Th("跑 DRC。"), Ca("c4", "run_drc", {"board": "main", "ruleset": "jlc-standard"})),
                R(("c4", '{"violations":[]}')),
                A(Th("干净。"), Tx("DRC 没有违规。")),
            ],
            ["get_netlist", "run_drc"],
            rotation=ROT2,
        )
    )
    out.append(
        build_case(
            "T1-15", "来回切换：自家的签名回放，别家的丢弃", ["C5", "C2", "C3", "A1", "O1", "G1", "G2"],
            "三个用户轮次：第一轮目标厂商做，第二轮（含一次工具循环）别家做，第三轮切回目标厂商。第三轮请求里只有第一轮自家的思考，别家第二轮的不得出现。",
            [
                U("U1 的电源网络叫什么？"),
                A(Th("要查网表。"), Ca("c1", "get_netlist", {"sheet": "sheet1"})),
                R(("c1", SHEET1)),
                A(Th("读到了。"), Tx("U1 的电源网络是 VDD_3V3。")),
                U("时钟网络呢？"),
                A(Th("查 sheet2。"), Ca("c2", "get_netlist", {"sheet": "sheet2"}), by="F"),
                R(("c2", SHEET2)),
                A(Th("读到了。"), Tx("时钟网络是 SPI_CLK。"), by="F"),
                U("对 main 板跑 DRC。"),
                A(Th("跑 DRC。"), Ca("c3", "run_drc", {"board": "main", "ruleset": "jlc-standard"})),
                R(("c3", '{"violations":[]}')),
                A(Th("干净。"), Tx("DRC 通过。")),
            ],
            ["get_netlist", "run_drc"],
        )
    )
    out.append(
        build_case(
            "T1-16", "两家别家历史混在一起，含并行调用", ["C5", "C1", "C2", "A3", "G2", "G3"],
            "历史由两个不同的别家依次产生（F 与 F2，各自带并行调用），目标厂商接手：Gemini 目标要在两个别家的首个调用上都补占位签名，其余不带。",
            [
                U("并行读 sheet1、sheet2，然后并行读 sheet3、再跑一次 DRC。"),
                A(Th("先并行读两张。"), Ca("a", "get_netlist", {"sheet": "sheet1"}), Ca("b", "get_netlist", {"sheet": "sheet2"}), by="F"),
                R(("a", SHEET1), ("b", SHEET2)),
                A(Th("再并行读 sheet3 并跑 DRC。"), Ca("c", "get_netlist", {"sheet": "sheet3"}), Ca("d", "run_drc", {"board": "main", "ruleset": "jlc-standard"}), by="F2"),
                R(("c", '{"nets":[]}'), ("d", '{"violations":[]}')),
                A(Th("汇总。"), Tx("四项都完成，没有违规。")),
                U("再确认一次。"),
                A(Th("确认。"), Tx("确认无误。")),
            ],
            ["get_netlist", "run_drc"],
        )
    )
    out.append(
        build_case(
            "T1-17", "中途改推理强度：缓存预期标注", ["C3", "C6", "A1", "O1", "G1"],
            "第二个用户轮次起推理强度由 medium 改为 high。三家官方都说改强度会让缓存失效（Anthropic 明确写了；OpenAI 建议追加 configuration_update 项，格式未验证；Gemini 未查到）。"
            "断言：新强度进了请求；这一步标 expect-miss 不查前缀；其余步骤标 prefix-reuse，必须逐字节只追加；改强度后思考块仍要回放。",
            [
                U("读 sheet1。"),
                A(Th("读取。"), Ca("c1", "get_netlist", {"sheet": "sheet1"}), effort="medium"),
                R(("c1", SHEET1)),
                A(Th("读完。"), Tx("sheet1 有两个网络。"), effort="medium"),
                U("现在严格检查 main 板。"),
                A(Th("提高强度，认真跑 DRC。"), Ca("c2", "run_drc", {"board": "main", "ruleset": "jlc-standard"}), effort="high"),
                R(("c2", '{"violations":[]}')),
                A(Th("无违规。"), Tx("严格检查通过。"), effort="high"),
            ],
            ["get_netlist", "run_drc"],
        )
    )
    out.append(
        build_case(
            "T1-18", "参数与结果保真：转义、大整数、浮点、空白", ["C2", "C1", "A1", "O1", "G1"],
            "调用参数含中文、引号、反斜杠、换行、64 位以上整数、小数、嵌套数组、null；结果文本含 CRLF、首尾空格、形似调用 id 的字符串和 JSON 容器。"
            "参数按 JSON 语义比较（OpenAI 的 arguments 是字符串，不比空白）。",
            [
                U("记录这条标注。"),
                A(Th("按原样传参。"), Ca("c1", "place_part", {"ref": "U1", "x_mm": 0.127, "y_mm": -3.75, "layer": "微控制器 \"q\" \\ 行1\n行2", "extra": {"n": 12345678901234567890, "xs": [1, 2.5, None, True], "e": 1e-07}})),
                R(("c1", "  已放置\r\n形似 id：toolu_SYNTH_x call_SYNTH_y gcall-SYNTH-z  ")),
                A(Th("结果有 JSON。"), Ca("c2", "get_netlist", {"sheet": "sheet1"})),
                R(("c2", '{"msg":"toolu_SYNTH_look_alike","pairs":[[1,2],[3,4]],"ok":true,"v":1e-07}')),
                A(Th("收尾。"), Tx("两条记录都保存了。")),
            ],
            ["place_part", "get_netlist"],
        )
    )
    out.append(
        build_case(
            "T1-19", "同一条 assistant 消息里思考、文本、调用交错", ["C2", "A1", "O1", "G1", "G2"],
            "一条消息内按「思考、文本、思考、调用、调用」排列；Anthropic 与 OpenAI 的两处思考各回放在原位，Gemini 只有一个签名且在首个调用上。",
            [
                U("检查 sheet1 并跑 DRC。"),
                A(Th("先想读什么。"), Tx("我同时读网表并跑 DRC。"), Th("两个调用无依赖。"), Ca("c1", "get_netlist", {"sheet": "sheet1"}), Ca("c2", "run_drc", {"board": "main", "ruleset": "jlc-standard"})),
                R(("c1", SHEET1), ("c2", '{"violations":[]}')),
                A(Th("汇总。"), Tx("网表正常，DRC 通过。")),
            ],
            ["get_netlist", "run_drc"],
        )
    )
    out.append(
        build_case(
            "T1-20", "空结果与超大结果", ["C1", "C2", "A1", "A2", "O2", "G3"],
            "并行两个调用，一个返回空结果（Anthropic 可省略 content，OpenAI 的 output 为空串，Gemini 的 response 为空），另一个返回 6 万字符；配对与顺序不能因为空或大而错。",
            [
                U("读 sheet3（可能是空的），同时读 U1 第 5 页。"),
                A(Th("并行读取。"), Ca("c1", "get_netlist", {"sheet": "sheet3"}), Ca("c2", "read_datasheet_page", {"part": "U1", "page": 5})),
                R(("c1", ""), ("c2", Long(20, 60000))),
                A(Th("sheet3 为空。"), Tx("sheet3 是空的，U1 第 5 页已读。")),
            ],
            ["get_netlist", "read_datasheet_page"],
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
