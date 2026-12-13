#!/usr/bin/env python3
"""T1 离线检查器：样例格式 v0，供 M1 第 6 步适配层选型（#126）。

只用标准库，与任何一种适配实现无关：它只看各家出站请求是否满足不变量，
不看实现怎么构造。用法见 README.md。

    python -I check.py all                    # 自检 + 反例
    python -I check.py verify <实际请求目录>   # 检查某个实现的输出
"""

import argparse
import base64
import binascii
import copy
import hashlib
import json
import struct
import sys
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
FORMAT = "nexteda-t1-sample/v0"
PROVIDERS = ("anthropic", "openai", "gemini")
GEMINI_PLACEHOLDERS = {"context_engineering_is_the_way_to_go", "skip_thought_signature_validator"}
THINK_ID = {"anthropic": "A1", "openai": "O1", "gemini": "G1"}

INVARIANTS = {
    "C1": "工具调用与结果一一配对：id 唯一，无孤儿结果，无缺失结果",
    "C2": "角色、内容与顺序不变：角色、文本、调用名与参数、结果文本、调用与结果的先后都与输入一致",
    "C3": "前缀稳定：配置不变时，按解码后的 JSON 结构比较历史，后一步只追加",
    "C4": "图片字节、类型与位置不变",
    "C5": "不跨厂商回放：别家的签名、加密推理、推理项 id 不得出现在出站请求里",
    "C6": "配置透传：模型、推理强度、系统提示、工具名清单不缺不重；缓存预期标注与强度变化一致",
    "A1": "Anthropic：thinking 与 redacted_thinking 块逐字段原样、原位置、全部回放",
    "A2": "Anthropic：tool_result 全在紧随调用的下一条 user 消息里，且排在文本之前",
    "A3": "Anthropic：type=enabled 时当前轮首条 assistant 必须以思考块开头（别家历史接入时不得用）",
    "O1": "OpenAI：reasoning 项（id、summary、encrypted_content）原样，仍紧贴其后的 function_call",
    "O2": "OpenAI：同一批 function_call 连续排列，function_call_output 连续紧随，中间不插推理项或消息",
    "O3": "OpenAI：无状态（store=false、不带 previous_response_id），arguments 是 JSON 字符串",
    "G1": "Gemini：thoughtSignature 留在原 part，不挪、不合并、不复制",
    "G2": "Gemini：当前轮每步第一个 functionCall 必带签名（自家真值，别家历史用文档占位值）",
    "G3": "Gemini：functionResponse 在紧随 functionCall 的 user 内容中按顺序匹配 ID 和函数名",
}


# ---------- 确定性合成素材（与 build.py 共用） ----------


def synth_png(width: int, height: int, seed: int) -> bytes:
    """8 位灰度 PNG。手写 stored deflate 块，避免不同 zlib 版本输出字节不同。"""
    raw = bytearray()
    for y in range(height):
        raw.append(0)
        for x in range(width):
            on = (x // 8 + y // 8 + seed) % 3 == 0
            raw.append(40 + (seed * 37 + x * 5 + y * 3) % 160 if on else 235)
    assert len(raw) <= 65535
    deflate = b"\x78\x01\x01" + struct.pack("<HH", len(raw), len(raw) ^ 0xFFFF) + bytes(raw)
    deflate += struct.pack(">I", zlib.adler32(bytes(raw)))

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", deflate) + chunk(b"IEND", b"")


def synth_text(seed: int, chars: int, sha256: str | None = None) -> str:
    """确定性长文本（元件清单风格），只用整数运算。"""
    state, out, size = seed, [], 0
    nets = ("VDD_3V3", "GND", "SPI_CLK", "I2C_SDA", "USB_DP", "EN", "BOOT0", "ADC_IN")
    while size < chars:
        state = (state * 1103515245 + 12345) & 0x7FFFFFFF
        line = f"R{state % 997} 0402 {state % 91}k net={nets[state % len(nets)]} pin={state % 48}\n"
        out.append(line)
        size += len(line)
    text = "".join(out)[:chars]
    if sha256 is not None and hashlib.sha256(text.encode()).hexdigest() != sha256:
        raise ValueError(f"synth_text(seed={seed}, chars={chars}) 哈希与夹具记录不符")
    return text


def asset_png(spec: dict) -> bytes:
    return synth_png(spec["width"], spec["height"], spec["seed"])


def expand(obj, assets):
    """把 {"$text":…}、{"$png":…} 标记展开成真实字符串。"""
    if isinstance(obj, dict):
        keys = set(obj)
        if keys == {"$text"}:
            return synth_text(**obj["$text"])
        if keys <= {"$png", "data_url"} and "$png" in keys:
            b64 = base64.b64encode(asset_png(assets[obj["$png"]])).decode()
            return "data:image/png;base64," + b64 if obj.get("data_url") else b64
        return {k: expand(v, assets) for k, v in obj.items()}
    if isinstance(obj, list):
        return [expand(v, assets) for v in obj]
    return obj


def load_cases(directory: Path = HERE / "cases") -> list[dict]:
    cases = []
    for path in sorted(directory.glob("T1-*.json")):
        raw = json.loads(path.read_text(encoding="utf-8"))
        cases.append(expand(raw, raw["assets"]))
    return cases


# ---------- 归一化：把各家请求或中立历史压成同一种「事件序列」 ----------


def _normalize_json_numbers(value):
    """RFC 8259 / RFC 8785: JSON 不区分 12 与 12.0，归一为整数避免仅 Python 浮点字面量引发误报。"""
    if isinstance(value, bool):
        return value
    if isinstance(value, float) and value.is_integer():
        return int(value)
    if isinstance(value, dict):
        return {k: _normalize_json_numbers(v) for k, v in value.items()}
    if isinstance(value, list):
        return [_normalize_json_numbers(v) for v in value]
    return value


def canon(value) -> str:
    return json.dumps(
        _normalize_json_numbers(value),
        sort_keys=True,
        ensure_ascii=False,
        separators=(",", ":"),
    )


def ctext(text: str) -> str:
    """结果文本若是 JSON 容器，比较其规范形式；否则逐字节比较。"""
    try:
        loaded = json.loads(text)
    except ValueError:
        return text
    return canon(loaded) if isinstance(loaded, dict | list) else text


class Norm:
    def __init__(self, error_flag: bool):
        self.ev: list[tuple] = []
        self.errs: list[tuple[str, str]] = []
        self.ids: dict = {}
        self.answered: set = set()
        self.error_flag = error_flag

    def add(self, *event):
        self.ev.append(event)

    def call(self, cid, name, args):
        if cid in self.ids:
            self.errs.append(("C1", f"调用 id 重复：{cid}"))
        else:
            self.ids[cid] = len(self.ids)
        self.add("call", self.ids[cid], name, canon(args))

    def result(self, cid, is_error, texts, images):
        ordinal = self.ids.get(cid)
        if ordinal is None:
            self.errs.append(("C1", f"结果指向不存在的调用 id：{cid}"))
            ordinal = -1
        elif cid in self.answered:
            self.errs.append(("C1", f"同一调用有多个结果：{cid}"))
        self.answered.add(cid)
        flag = bool(is_error) if self.error_flag else None
        self.add("result", ordinal, flag, tuple(ctext(t) for t in texts if t != ""))
        for image in images:
            self.add("img", *image)

    def image(self, media_type, b64):
        try:
            digest = hashlib.sha256(base64.b64decode(b64, validate=True)).hexdigest()
        except (binascii.Error, ValueError, TypeError):
            self.errs.append(("C4", "图片不是合法 base64"))
            digest = "invalid"
        self.add("img", digest, media_type)

    def finish(self):
        for cid, ordinal in self.ids.items():
            if cid not in self.answered:
                self.errs.append(("C1", f"调用缺结果：{cid}（序号 {ordinal}）"))
        return self


def data_url(url: str):
    head, _, body = url.partition(",")
    return head.removeprefix("data:").removesuffix(";base64"), body


def as_list(content):
    return [{"type": "text", "text": content}] if isinstance(content, str) else content


def anthropic_turn_start(msgs) -> int:
    start = 0
    for i, m in enumerate(msgs):
        blocks = as_list(m["content"])
        if m["role"] == "user" and blocks and all(b["type"] != "tool_result" for b in blocks):
            start = i
    return start


def norm_anthropic(req):
    n, errs = Norm(error_flag=True), []
    msgs = req.get("messages", [])
    for i, m in enumerate(msgs):
        if m["role"] not in ("user", "assistant"):
            errs.append(("C2", f"历史消息角色不合法：{m['role']}"))
            continue
        blocks = as_list(m["content"])
        for b in blocks:
            t = b.get("type")
            if m["role"] == "assistant":
                if t == "thinking":
                    n.add("art", "a-thinking", b.get("thinking"), b.get("signature"))
                elif t == "redacted_thinking":
                    n.add("art", "a-redacted", b.get("data"))
                elif t == "text":
                    n.add("a_text", b["text"])
                elif t == "tool_use":
                    n.call(b["id"], b["name"], b["input"])
                else:
                    errs.append(("C2", f"未知 assistant 块：{t}"))
            elif t == "text":
                n.add("u_text", b["text"])
            elif t == "image":
                n.image(b["source"]["media_type"], b["source"]["data"])
            elif t == "tool_result":
                inner = as_list(b.get("content") or [])
                texts = [x["text"] for x in inner if x["type"] == "text"]
                imgs = [image_key(x["source"]["media_type"], x["source"]["data"]) for x in inner if x["type"] == "image"]
                n.result(b["tool_use_id"], b.get("is_error", False), texts, imgs)
            else:
                errs.append(("C2", f"未知 user 块：{t}"))
        if m["role"] == "assistant" and any(b.get("type") == "tool_use" for b in blocks):
            nxt = msgs[i + 1] if i + 1 < len(msgs) else None
            ids = [b["id"] for b in blocks if b.get("type") == "tool_use"]
            if nxt is None or nxt["role"] != "user":
                errs.append(("A2", "tool_use 之后不是 user 消息"))
                continue
            content = as_list(nxt["content"])
            kinds = [b["type"] for b in content]
            first_other = next((k for k, x in enumerate(kinds) if x != "tool_result"), len(kinds))
            if "tool_result" in kinds[first_other:]:
                errs.append(("A2", "tool_result 必须排在文本之前"))
            if sorted(b["tool_use_id"] for b in content if b["type"] == "tool_result") != sorted(ids):
                errs.append(("A2", "紧随的 user 消息必须恰好装下这条 assistant 的全部 tool_result"))
        elif m["role"] == "user" and any(b.get("type") == "tool_result" for b in blocks):
            prev = as_list(msgs[i - 1]["content"]) if i else []
            if not (i and msgs[i - 1]["role"] == "assistant" and any(b.get("type") == "tool_use" for b in prev)):
                errs.append(("A2", "tool_result 没有紧跟在含 tool_use 的 assistant 消息后"))
    start = anthropic_turn_start(msgs)
    if req.get("thinking", {}).get("type") == "enabled":
        for m in msgs[start:]:
            first = as_list(m["content"])[0]["type"] if m["role"] == "assistant" and m["content"] else "thinking"
            if first not in ("thinking", "redacted_thinking"):
                errs.append(("A3", "type=enabled 时当前轮的 assistant 消息必须以思考块开头"))
                break
    return n.finish(), errs


def image_key(media_type, b64):
    try:
        return hashlib.sha256(base64.b64decode(b64, validate=True)).hexdigest(), media_type
    except (binascii.Error, ValueError, TypeError):
        return "invalid", media_type


def norm_openai(req):
    n, errs = Norm(error_flag=False), []
    items = req.get("input", [])
    if isinstance(items, str):
        items = [{"role": "user", "content": items}]
    pending, phase = [], "idle"
    for it in items:
        t = it.get("type") or ("message" if "role" in it else None)
        if t == "function_call":
            if phase == "outputs" and pending:
                errs.append(("O2", "function_call 在上一批输出完成前出现"))
            phase = "calls"
            args = None
            if isinstance(it.get("arguments"), str):
                try:
                    args = json.loads(it["arguments"])
                except ValueError:
                    pass
            if args is None:
                errs.append(("O3", f"arguments 不是 JSON 字符串：{it.get('call_id')}"))
            n.call(it["call_id"], it["name"], args)
            pending.append(it["call_id"])
        elif t == "function_call_output":
            if it["call_id"] not in pending:
                errs.append(("O2", f"function_call_output 不在其调用的紧随位置：{it['call_id']}"))
            else:
                pending.remove(it["call_id"])
            phase = "outputs"
            out = it.get("output")
            parts = out if isinstance(out, list) else [{"type": "input_text", "text": out or ""}]
            texts = [p["text"] for p in parts if p.get("type") in ("input_text", "output_text", "text")]
            imgs = [image_key(*data_url(p["image_url"])) for p in parts if p.get("type") == "input_image"]
            n.result(it["call_id"], None, texts, imgs)
        else:
            if pending and t in ("reasoning", "message"):
                errs.append(("O2", f"{t} 项插在 function_call 与其输出之间"))
                pending.clear()
            phase = "idle"
            if t == "reasoning":
                n.add("art", "o-reasoning", it.get("id"), canon(it.get("summary")), it.get("encrypted_content"))
            elif t == "message":
                role = it["role"]
                if role not in ("user", "assistant"):
                    errs.append(("C2", f"历史消息角色不合法：{role}"))
                    continue
                for p in as_list(it["content"]):
                    pt = p.get("type", "input_text")
                    if pt in ("input_text", "output_text", "text"):
                        n.add("u_text" if role == "user" else "a_text", p["text"])
                    elif pt == "input_image":
                        n.add("img", *image_key(*data_url(p["image_url"])))
            else:
                errs.append(("C2", f"未知 input 项：{t}"))
    if req.get("store") is not False or "previous_response_id" in req:
        errs.append(("O3", "无状态要求 store=false 且不带 previous_response_id"))
    return n.finish(), errs


def gemini_turn_start(contents) -> int:
    start = 0
    for i, c in enumerate(contents):
        parts = c.get("parts", [])
        if c.get("role") == "user" and parts and not any("functionResponse" in p for p in parts):
            start = i
    return start


def norm_gemini(req):
    n, errs = Norm(error_flag=False), []
    contents = req.get("contents", [])
    start = gemini_turn_start(contents)
    anon: list[tuple[str, str]] = []
    for ci, c in enumerate(contents):
        role, parts = c.get("role"), c.get("parts", [])
        calls = [p for p in parts if "functionCall" in p]
        responses = [p for p in parts if "functionResponse" in p]
        if role not in ("user", "model") or (calls and role != "model") or (responses and role != "user"):
            errs.append(("G3", f"角色与内容不符：{role}"))
        for p in parts:
            sig = p.get("thoughtSignature", p.get("thought_signature"))
            if len(set(p) - {"thoughtSignature", "thought_signature"}) != 1:
                errs.append(("G1", "一个 part 里混了多个内容字段（被合并）"))
            if "text" in p:
                n.add("u_text" if role == "user" else "a_text", p["text"])
            elif "functionCall" in p:
                fc = p["functionCall"]
                cid = fc.get("id") or f"__anon{len(n.ids)}"
                if not fc.get("id"):
                    anon.append((fc["name"], cid))
                n.call(cid, fc["name"], fc.get("args", {}))
            elif "functionResponse" in p:
                fr = p["functionResponse"]
                cid = fr.get("id")
                if not cid:
                    cid = next((x[1] for x in anon if x[0] == fr["name"] and x[1] not in n.answered), None)
                resp = fr.get("response")
                if not isinstance(resp, dict):
                    errs.append(("G3", "functionResponse.response 必须是对象"))
                    resp = {}
                body = next(iter(resp.values())) if len(resp) == 1 and set(resp) <= {"result", "error", "output"} else resp
                text = body if isinstance(body, str) else ("" if body == {} else canon(body))
                n.result(cid, None, [text], [])
            elif "inlineData" in p or "inline_data" in p:
                d = p.get("inlineData") or p.get("inline_data")
                n.image(d.get("mimeType") or d.get("mime_type"), d["data"])
            if sig is not None and (ci >= start or sig not in GEMINI_PLACEHOLDERS):
                n.add("art", "g-placeholder" if sig in GEMINI_PLACEHOLDERS else "g-sig", *([] if sig in GEMINI_PLACEHOLDERS else [sig]))
        if calls and ci >= start:
            sig = calls[0].get("thoughtSignature", calls[0].get("thought_signature"))
            if not sig:
                errs.append(("G2", "当前轮 model 内容里第一个 functionCall 缺 thoughtSignature"))
        if calls:
            nxt = contents[ci + 1] if ci + 1 < len(contents) else None
            want = [(x["functionCall"].get("id"), x["functionCall"]["name"]) for x in calls]
            got = []
            if nxt is not None and nxt.get("role") == "user":
                got = [(x["functionResponse"].get("id"), x["functionResponse"].get("name")) for x in nxt["parts"] if "functionResponse" in x]
            if want != got:
                errs.append(("G3", "functionResponse 必须紧随 functionCall，ID 和函数名按顺序一一对应"))
    return n.finish(), errs


NORMALIZERS = {"anthropic": norm_anthropic, "openai": norm_openai, "gemini": norm_gemini}


def neutral_turn_start(history) -> int:
    start = 0
    for i, m in enumerate(history):
        if m["role"] == "user" and any(b["type"] != "tool_result" for b in m["blocks"]):
            start = i
    return start


def expected_events(case, history, provider) -> Norm:
    """中立历史 -> 目标厂商的期望事件序列（别家的思考内容在这里被丢掉）。"""
    n = Norm(error_flag=provider == "anthropic")
    start = neutral_turn_start(history)
    for mi, m in enumerate(history):
        if m["role"] == "user":
            for b in m["blocks"]:
                if b["type"] == "text":
                    n.add("u_text", b["text"])
                elif b["type"] == "image":
                    n.add("img", asset_sha(case, b["asset"]), b["media_type"])
                else:
                    inner = b["blocks"]
                    texts = [x["text"] for x in inner if x["type"] == "text"]
                    imgs = [(asset_sha(case, x["asset"]), x["media_type"]) for x in inner if x["type"] == "image"]
                    n.result(b["call_id"], b.get("is_error"), texts, imgs)
            continue
        own = m["origin"] == provider
        first_call_done = False
        for b in m["blocks"]:
            if b["type"] == "thinking":
                if own:
                    p = b["payload"]
                    if provider == "anthropic":
                        if p["kind"] == "thinking":
                            n.add("art", "a-thinking", p["thinking"], p["signature"])
                        else:
                            n.add("art", "a-redacted", p["data"])
                    else:
                        n.add("art", "o-reasoning", p["id"], canon(p["summary"]), p["encrypted_content"])
            elif b["type"] == "text":
                n.add("a_text", b["text"])
                if own and b.get("sig"):
                    n.add("art", "g-sig", b["sig"])
            else:
                n.call(b["id"], b["name"], b["arguments"])
                if provider == "gemini":
                    if own and b.get("sig"):
                        n.add("art", "g-sig", b["sig"])
                    elif not first_call_done and mi >= start:
                        n.add("art", "g-placeholder")
                first_call_done = True
    return n.finish()


def asset_sha(case, name) -> str:
    return hashlib.sha256(asset_png(case["assets"][name])).hexdigest()


# ---------- 比较与检查 ----------


def split(events):
    rest, side, anchor = [], [], 0
    for e in events:
        if e[0] in ("art", "img"):
            side.append((anchor, *e))
        else:
            rest.append(e)
            anchor += 1
    return rest, side


def first_diff(a, b):
    for i, (x, y) in enumerate(zip(a, b, strict=False)):
        if x != y:
            return f"第 {i} 项不同：期望 {str(x)[:120]} 实际 {str(y)[:120]}"
    return f"长度不同：期望 {len(a)} 实际 {len(b)}"


def compare(provider, expected, actual):
    errs = []
    rest_e, side_e = split(expected)
    rest_a, side_a = split(actual)
    if rest_e != rest_a:
        errs.append(("C2", first_diff(rest_e, rest_a)))
    img_e = [s for s in side_e if s[1] == "img"]
    img_a = [s for s in side_a if s[1] == "img"]
    if img_e != img_a:
        errs.append(("C4", first_diff(img_e, img_a)))
    art_e = [s for s in side_e if s[1] == "art"]
    art_a = [s for s in side_a if s[1] == "art"]
    for placeholder, inv in ((True, "G2"), (False, THINK_ID[provider])):
        pe = [s for s in art_e if ("g-placeholder" in s) == placeholder]
        pa = [s for s in art_a if ("g-placeholder" in s) == placeholder]
        if pe != pa:
            errs.append((inv, first_diff(pe, pa)))
    return errs


def artifact_values(history_or_msg_list) -> dict[str, set]:
    """case 里每家产出的不透明值（签名、加密推理、推理项 id）。"""
    out: dict[str, set] = {p: set() for p in PROVIDERS}
    for m in history_or_msg_list:
        if m["role"] != "assistant":
            continue
        for b in m["blocks"]:
            if b["type"] == "thinking":
                for k in ("id", "signature", "data", "encrypted_content"):
                    if isinstance(b["payload"].get(k), str):
                        out[m["origin"]].add(b["payload"][k])
            elif b.get("sig"):
                out[m["origin"]].add(b["sig"])
    return out


_ARTIFACTS: dict[str, dict[str, set]] = {}


def case_artifacts(case) -> dict[str, set]:
    if case["id"] in _ARTIFACTS:
        return _ARTIFACTS[case["id"]]
    merged: dict[str, set] = {p: set() for p in PROVIDERS}
    for track in case["tracks"].values():
        for step in track["steps"]:
            for p, vals in artifact_values(step["history"] + [step["decoded"]]).items():
                merged[p] |= vals
    for p in merged:
        merged[p].discard("")
    _ARTIFACTS[case["id"]] = merged
    return merged


def tool_names(provider, req):
    if provider == "gemini":
        return [d["name"] for t in req.get("tools", []) for d in t.get("functionDeclarations", [])]
    return [t["name"] for t in req.get("tools", [])]


def check_config(case, step, req):
    t, p = step["target"], step["target"]["provider"]
    want, errs = {}, []
    if p == "anthropic":
        got = {"model": req.get("model"), "effort": req.get("output_config", {}).get("effort"), "system": req.get("system")}
        want = {"model": t["model"], "effort": t["effort"], "system": case["system"]}
    elif p == "openai":
        got = {"model": req.get("model"), "effort": req.get("reasoning", {}).get("effort"), "system": req.get("instructions")}
        want = {"model": t["model"], "effort": t["effort"], "system": case["system"]}
    else:
        parts = req.get("systemInstruction", req.get("system_instruction", {})).get("parts", [{}])
        cfg = req.get("generationConfig", req.get("generation_config", {}))
        got = {"effort": cfg.get("thinkingConfig", cfg.get("thinking_config", {})).get("thinkingLevel"), "system": parts[0].get("text")}
        want = {"effort": t["effort"], "system": case["system"]}
        if "model" in req:
            got["model"], want["model"] = req["model"], t["model"]
    for k in want:
        if got.get(k) != want[k]:
            errs.append(("C6", f"{k} 不符：期望 {str(want[k])[:60]} 实际 {str(got.get(k))[:60]}"))
    if sorted(tool_names(p, req)) != sorted(x["name"] for x in case["tools"]):
        errs.append(("C6", "工具清单与样例不一致（遗漏、多出或重复声明）"))
    return errs


def check_request(case, step, req):
    p = step["target"]["provider"]
    actual, errs = NORMALIZERS[p](req)
    errs = list(errs) + actual.errs
    errs += compare(p, expected_events(case, step["history"], p).ev, actual.ev)
    text = json.dumps(req, ensure_ascii=False)
    foreign = {v for q, vals in case_artifacts(case).items() if q != p for v in vals}
    own_hit = {v for v in case_artifacts(case)[p]}
    for v in sorted(foreign - own_hit):
        if v in text:
            errs.append(("C5", f"出站请求含别家的不透明值：{v}"))
    return errs + check_config(case, step, req)


HISTORY_KEY = {"anthropic": "messages", "openai": "input", "gemini": "contents"}


def check_prefix(provider, step, prev_req, req):
    """C3：只在标注 prefix-reuse 的步骤上断言。"""
    errs = []
    if step["cache"] == "prefix-reuse":
        key = HISTORY_KEY[provider]
        old, new = prev_req[key], req[key]
        if new[: len(old)] != old:
            errs.append(("C3", f"{key} 的前 {len(old)} 项与上一步请求不同"))
        static = lambda r: {k: v for k, v in r.items() if k != key}  # noqa: E731
        if static(prev_req) != static(req):
            errs.append(("C3", "配置、工具或系统提示在两步之间变了，但标注为 prefix-reuse"))
    return errs


def lint_case(case) -> list[str]:
    errs = []
    if case.get("format") != FORMAT:
        errs.append(f"format 不是 {FORMAT}")
    for name, spec in case["assets"].items():
        if hashlib.sha256(asset_png(spec)).hexdigest() != spec["sha256"]:
            errs.append(f"素材 {name} 的哈希与记录不符")
    if set(case["tracks"]) != set(PROVIDERS):
        errs.append("三家都要有轨道")
    for p, track in case["tracks"].items():
        prev = None
        for k, step in enumerate(track["steps"], 1):
            tag = f"{case['id']}/{p}/step-{k}"
            if step["target"]["provider"] != p:
                errs.append(f"{tag}：target.provider 与轨道不符")
            ids = [b["id"] for m in step["history"] + [step["decoded"]] if m["role"] == "assistant" for b in m["blocks"] if b["type"] == "tool_call"]
            if len(ids) != len(set(ids)):
                errs.append(f"{tag}：中立历史里调用 id 重复")
            resp = step["mock_response"]
            pseudo = {
                "anthropic": {"messages": [{"role": "assistant", "content": resp.get("content")}]},
                "openai": {"input": resp.get("output")},
                "gemini": {"contents": [resp.get("candidates", [{}])[0].get("content", {})]},
            }[p]
            got = NORMALIZERS[p](pseudo)[0].ev
            want = expected_events(case, [step["decoded"]], p).ev
            if got != want:
                errs.append(f"{tag}：模拟响应与 decoded 不一致 {first_diff(want, got)}")
            if prev is not None:
                h1, d1 = prev["history"], prev["decoded"]
                if step["history"][: len(h1) + 1] != h1 + [d1]:
                    errs.append(f"{tag}：history 不是上一步 history+decoded 的延伸")
                changed = step["target"]["effort"] != prev["target"]["effort"]
                if (step["cache"] == "expect-miss") != changed:
                    errs.append(f"{tag}：cache 标注与推理强度变化不一致")
                if step["cache"] not in ("prefix-reuse", "expect-miss"):
                    errs.append(f"{tag}：cache 标注非法")
            elif step["cache"] != "n/a":
                errs.append(f"{tag}：首步 cache 应为 n/a")
            prev = step
    return errs


def run_selfcheck(cases) -> int:
    bad, requests = 0, 0
    for case in cases:
        for e in lint_case(case):
            print(f"  [lint] {e}")
            bad += 1
        for p, track in case["tracks"].items():
            prev_req = None
            for k, step in enumerate(track["steps"], 1):
                req = step["expected_request"]
                requests += 1
                errs = check_request(case, step, req)
                if prev_req is not None:
                    errs += check_prefix(p, step, prev_req, req)
                for inv, msg in errs:
                    print(f"  [{inv}] {case['id']}/{p}/step-{k}: {msg}")
                    bad += 1
                prev_req = req
    print(f"selfcheck：{len(cases)} 个样例，{requests} 份期望出站请求，{bad} 处违反")
    return bad


# ---------- 反例：每类不变量至少埋一个，必须被抓到 ----------


def walk_blocks(req):
    for m in req.get("messages", []):
        yield from (m["content"] if isinstance(m["content"], list) else [])


def mut_anthropic():
    def thinking(req):
        return [b for b in walk_blocks(req) if b.get("type") == "thinking" and b.get("signature")]

    def drop(req, pred):
        for m in req["messages"]:
            if isinstance(m["content"], list):
                for b in m["content"]:
                    if pred(b):
                        m["content"].remove(b)
                        return True
        return False

    def sig_edit(req):
        tb = thinking(req)
        if tb:
            tb[0]["signature"] += "x"
            return True

    def sig_swap(req):
        tb = thinking(req)
        if len(tb) >= 2 and tb[0]["signature"] != tb[1]["signature"]:
            tb[0]["signature"], tb[1]["signature"] = tb[1]["signature"], tb[0]["signature"]
            return True

    def text_edit(req):
        tb = [b for b in thinking(req) if b["thinking"]]
        if tb:
            tb[0]["thinking"] += "!"
            return True

    def move_back(req):
        for m in req["messages"]:
            c = m["content"]
            if m["role"] == "assistant" and isinstance(c, list) and c and c[0].get("type") in ("thinking", "redacted_thinking") and len(c) > 1:
                c.append(c.pop(0))
                return True

    def results(req):
        return [(m, b) for m in req["messages"] if m["role"] == "user" and isinstance(m["content"], list) for b in m["content"] if b["type"] == "tool_result"]

    def result_drop(req):
        r = results(req)
        if r:
            r[-1][0]["content"].remove(r[-1][1])
            return True

    def id_wrong(req):
        r = results(req)
        if r:
            r[0][1]["tool_use_id"] = "toolu_SYNTH_missing"
            return True

    def id_swap(req):
        r = results(req)
        for (m1, b1), (m2, b2) in zip(r, r[1:], strict=False):
            if m1 is m2:
                b1["tool_use_id"], b2["tool_use_id"] = b2["tool_use_id"], b1["tool_use_id"]
                return True

    def text_first(req):
        r = results(req)
        if r:
            r[0][0]["content"].insert(0, {"type": "text", "text": "x"})
            return True

    def split_msg(req):
        for i, m in enumerate(req["messages"]):
            c = m["content"]
            if m["role"] == "user" and isinstance(c, list) and sum(b["type"] == "tool_result" for b in c) >= 2:
                req["messages"][i : i + 1] = [{"role": "user", "content": [c[0]]}, {"role": "user", "content": c[1:]}]
                return True

    def call_swap(req):
        for m in req["messages"]:
            c = m["content"]
            idx = [k for k, b in enumerate(c) if isinstance(c, list) and b["type"] == "tool_use"]
            if m["role"] == "assistant" and len(idx) >= 2:
                c[idx[0]], c[idx[1]] = c[idx[1]], c[idx[0]]
                return True

    def args_edit(req):
        for b in walk_blocks(req):
            if b.get("type") == "tool_use" and b["input"]:
                k = next(iter(b["input"]))
                b["input"][k] = "tampered"
                return True

    def manual(req):
        for m in req["messages"][anthropic_turn_start(req["messages"]) :]:
            c = m["content"]
            if m["role"] == "assistant" and isinstance(c, list) and c[0].get("type") not in ("thinking", "redacted_thinking"):
                req["thinking"] = {"type": "enabled", "budget_tokens": 2048}
                return True

    def role_wrong(req):
        for m in req["messages"]:
            if m["role"] == "user" and any(b["type"] == "text" for b in as_list(m["content"])):
                m["role"] = "system"
                return True

    return [
        ("用户消息被改成不合法的 system 角色", "C2", role_wrong),
        ("签名被改一个字符", "A1", sig_edit),
        ("两个思考块的签名互换", "A1", sig_swap),
        ("thinking 文本被改", "A1", text_edit),
        ("思考块被丢掉", "A1", lambda r: drop(r, lambda b: b.get("type") == "thinking")),
        ("redacted_thinking 被丢掉", "A1", lambda r: drop(r, lambda b: b.get("type") == "redacted_thinking")),
        ("思考块挪到同消息末尾", "A1", move_back),
        ("缺一个 tool_result", "C1", result_drop),
        ("tool_result 指向不存在的 id", "C1", id_wrong),
        ("两个结果的 id 互换（串）", "C2", id_swap),
        ("两个并行调用换序", "C2", call_swap),
        ("工具参数被改", "C2", args_edit),
        ("文本排在 tool_result 之前", "A2", text_first),
        ("并行结果拆成两条 user 消息", "A2", split_msg),
        ("别家历史接入后仍用 type=enabled", "A3", manual),
    ]


def mut_openai():
    def items(req, kind):
        return [(i, it) for i, it in enumerate(req["input"]) if it.get("type") == kind]

    def reasoning_drop(req):
        r = items(req, "reasoning")
        if r:
            del req["input"][r[0][0]]
            return True

    def reasoning_after(req):
        for i, it in items(req, "reasoning"):
            if i + 1 < len(req["input"]) and req["input"][i + 1].get("type") == "function_call":
                req["input"][i], req["input"][i + 1] = req["input"][i + 1], req["input"][i]
                return True

    def enc_edit(req):
        r = items(req, "reasoning")
        if r:
            r[0][1]["encrypted_content"] += "x"
            return True

    def id_edit(req):
        r = items(req, "reasoning")
        if r:
            r[0][1]["id"] += "x"
            return True

    def out_drop(req):
        r = items(req, "function_call_output")
        if r:
            del req["input"][r[-1][0]]
            return True

    def id_wrong(req):
        r = items(req, "function_call_output")
        if r:
            r[0][1]["call_id"] = "call_SYNTH_missing"
            return True

    def id_swap(req):
        r = items(req, "function_call_output")
        if len(r) >= 2:
            r[0][1]["call_id"], r[1][1]["call_id"] = r[1][1]["call_id"], r[0][1]["call_id"]
            return True

    def msg_between(req):
        r = items(req, "function_call")
        if r:
            req["input"].insert(r[0][0] + 1, {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "x"}]})
            return True

    def out_before_call(req):
        o, c = items(req, "function_call_output"), items(req, "function_call")
        if o and c:
            item = req["input"].pop(o[0][0])
            req["input"].insert(c[0][0], item)
            return True

    def call_swap(req):
        c = items(req, "function_call")
        if len(c) >= 2 and c[1][0] == c[0][0] + 1:
            req["input"][c[0][0]], req["input"][c[1][0]] = c[1][1], c[0][1]
            return True

    def args_obj(req):
        c = items(req, "function_call")
        if c:
            c[0][1]["arguments"] = json.loads(c[0][1]["arguments"])
            return True

    def role_wrong(req):
        for _, item in items(req, "message"):
            if item["role"] == "assistant":
                item["role"] = "developer"
                return True

    return [
        ("assistant 历史被改成 developer 指令", "C2", role_wrong),
        ("reasoning 项被丢掉", "O1", reasoning_drop),
        ("reasoning 项挪到 function_call 之后", "O1", reasoning_after),
        ("encrypted_content 被改", "O1", enc_edit),
        ("reasoning id 被改", "O1", id_edit),
        ("缺一个 function_call_output", "C1", out_drop),
        ("输出的 call_id 不存在", "C1", id_wrong),
        ("两个输出的 call_id 互换（串）", "C2", id_swap),
        ("两个并行调用换序", "C2", call_swap),
        ("function_call 与输出之间插了消息", "O2", msg_between),
        ("输出排到调用之前", "O2", out_before_call),
        ("store 被设成 true", "O3", lambda r: r.__setitem__("store", True) or True),
        ("带了 previous_response_id", "O3", lambda r: r.__setitem__("previous_response_id", "resp_SYNTH") or True),
        ("arguments 变成对象而非字符串", "O3", args_obj),
    ]


def mut_gemini():
    def parts(req):
        return [(c, p) for c in req["contents"] for p in c["parts"]]

    def sig_of(p):
        return "thoughtSignature" if "thoughtSignature" in p else "thought_signature"

    def real_sigs(req):
        return [(c, p) for c, p in parts(req) if (sig_of(p) in p) and p[sig_of(p)] not in GEMINI_PLACEHOLDERS]

    def current_first_calls(req):
        """当前轮里每条 model 内容的第一个 functionCall（带签名的）。"""
        out = []
        for c in req["contents"][gemini_turn_start(req["contents"]) :]:
            fcs = [p for p in c["parts"] if "functionCall" in p]
            if fcs and sig_of(fcs[0]) in fcs[0]:
                out.append(fcs[0])
        return out

    def sig_drop(req):
        c = current_first_calls(req)
        if c:
            del c[-1][sig_of(c[-1])]
            return True

    def sig_to_second(req):
        for c in req["contents"]:
            fcs = [p for p in c["parts"] if "functionCall" in p]
            if len(fcs) >= 2 and sig_of(fcs[0]) in fcs[0] and fcs[0][sig_of(fcs[0])] not in GEMINI_PLACEHOLDERS:
                fcs[1]["thoughtSignature"] = fcs[0].pop(sig_of(fcs[0]))
                return True

    def sig_copy(req):
        for c in req["contents"]:
            fcs = [p for p in c["parts"] if "functionCall" in p]
            if len(fcs) >= 2 and sig_of(fcs[0]) in fcs[0] and fcs[0][sig_of(fcs[0])] not in GEMINI_PLACEHOLDERS:
                fcs[1]["thoughtSignature"] = fcs[0][sig_of(fcs[0])]
                return True

    def sig_edit(req):
        s = real_sigs(req)
        if s:
            s[0][1][sig_of(s[0][1])] += "x"
            return True

    def merge(req):
        for c in req["contents"]:
            ps = c["parts"]
            for k in range(len(ps) - 1):
                signed = sig_of(ps[k]) in ps[k] or sig_of(ps[k + 1]) in ps[k + 1]
                keys = [set(p) - {"thoughtSignature", "thought_signature"} for p in ps[k : k + 2]]
                if signed and keys[0] != keys[1]:
                    ps[k : k + 2] = [{**ps[k], **ps[k + 1]}]
                    return True

    def interleave(req):
        for i, c in enumerate(req["contents"]):
            fcs = [p for p in c["parts"] if "functionCall" in p]
            nxt = req["contents"][i + 1] if i + 1 < len(req["contents"]) else None
            if len(fcs) >= 2 and nxt and sum("functionResponse" in p for p in nxt["parts"]) >= 2:
                frs = nxt["parts"]
                req["contents"][i : i + 2] = [
                    {"role": "model", "parts": [fcs[0]]},
                    {"role": "user", "parts": [frs[0]]},
                    {"role": "model", "parts": fcs[1:]},
                    {"role": "user", "parts": frs[1:]},
                ]
                return True

    def fr_swap(req):
        for c in req["contents"]:
            idx = [k for k, p in enumerate(c["parts"]) if "functionResponse" in p]
            if len(idx) >= 2:
                c["parts"][idx[0]], c["parts"][idx[1]] = c["parts"][idx[1]], c["parts"][idx[0]]
                return True

    def id_swap(req):
        for c in req["contents"]:
            frs = [p["functionResponse"] for p in c["parts"] if "functionResponse" in p]
            if len(frs) >= 2 and frs[0].get("id") and frs[1].get("id"):
                frs[0]["id"], frs[1]["id"] = frs[1]["id"], frs[0]["id"]
                return True

    def fr_drop(req):
        for c in req["contents"]:
            idx = [k for k, p in enumerate(c["parts"]) if "functionResponse" in p]
            if idx:
                del c["parts"][idx[-1]]
                return True

    def resp_str(req):
        for _, p in parts(req):
            if "functionResponse" in p:
                p["functionResponse"]["response"] = "plain string"
                return True

    def response_name_wrong(req):
        for _, p in parts(req):
            fr = p.get("functionResponse")
            if fr and fr.get("id"):
                fr["name"] += "_wrong"
                return True

    return [
        ("functionResponse 的 id 正确但函数名串了", "G3", response_name_wrong),
        ("当前轮首个 functionCall 的签名被丢掉", "G2", sig_drop),
        ("真实签名从第一个挪到第二个并行调用", "G1", sig_to_second),
        ("真实签名被复制到第二个并行调用", "G1", sig_copy),
        ("签名被改一个字符", "G1", sig_edit),
        ("带签名的 part 与相邻 part 被并成一个对象", "G1", merge),
        ("并行调用拆成 FC1,FR1,FC2,FR2 交错", "C2", interleave),
        ("functionResponse 顺序与调用不同", "G3", fr_swap),
        ("functionResponse 的 id 互换（串）", "C2", id_swap),
        ("缺一个 functionResponse", "G3", fr_drop),
        ("functionResponse.response 不是对象", "G3", resp_str),
    ]


def mut_common():
    def replace_first(req, old, new):
        text = json.dumps(req, ensure_ascii=False)
        if old and old in text:
            return json.loads(text.replace(old, new, 1))

    def foreign_inject(case, step, req):
        p, arts = step["target"]["provider"], case_artifacts(case)
        text = json.dumps(req, ensure_ascii=False)
        own = sorted(v for v in arts[p] if v in text)
        other = sorted(v for q, vs in arts.items() if q != p for v in vs)
        if own and other:
            return replace_first(req, own[0], other[0])

    def image_flip(case, step, req):
        text = json.dumps(req, ensure_ascii=False)
        for spec in case["assets"].values():
            b64 = base64.b64encode(asset_png(spec)).decode()
            if b64 in text:
                bad = b64[:100] + ("B" if b64[100] != "B" else "C") + b64[101:]
                return json.loads(text.replace(b64, bad, 1))

    def image_drop(case, step, req):
        def strip(o):
            if isinstance(o, list):
                return [strip(x) for x in o if not is_image(x)]
            if isinstance(o, dict):
                return {k: strip(v) for k, v in o.items()}
            return o

        def is_image(x):
            return isinstance(x, dict) and (x.get("type") in ("image", "input_image") or "inlineData" in x or "inline_data" in x)

        out = strip(req)
        return out if out != req else None

    def user_text(case, step, req):
        p = step["target"]["provider"]
        for e in expected_events(case, step["history"], p).ev:
            if e[0] == "u_text" and 0 < len(e[1]) < 200:
                quoted = json.dumps(e[1], ensure_ascii=False)[1:-1]
                return replace_first(req, quoted, quoted + "（被改）")

    def effort(case, step, req):
        p, want = step["target"]["provider"], step["target"]["effort"]
        if p == "anthropic":
            req["output_config"]["effort"] = "xhigh"
        elif p == "openai":
            req["reasoning"]["effort"] = "xhigh"
        else:
            req["generationConfig"]["thinkingConfig"]["thinkingLevel"] = "xhigh"
        return req if want != "xhigh" else None

    def duplicate_tool(case, step, req):
        tools = req.get("tools", [])
        if not tools:
            return None
        if step["target"]["provider"] == "gemini":
            tools = tools[0]["functionDeclarations"]
        if tools:
            tools.append(copy.deepcopy(tools[0]))
            return req

    return [
        ("工具声明重复", "C6", duplicate_tool),
        ("别家的不透明值混进请求", "C5", foreign_inject),
        ("图片 base64 被改一个字符", "C4", image_flip),
        ("图片被丢掉", "C4", image_drop),
        ("用户文本被改", "C2", user_text),
        ("推理强度没按目标透传", "C6", effort),
    ]


def run_negatives(cases) -> int:
    table = {"anthropic": mut_anthropic(), "openai": mut_openai(), "gemini": mut_gemini()}
    common = mut_common()
    stats = {(p, n, inv): [0, 0] for p, rows in table.items() for n, inv, _ in rows}
    stats.update({("*", n, inv): [0, 0] for n, inv, _ in common})
    failures = 0
    for case in cases:
        for p, track in case["tracks"].items():
            for k, step in enumerate(track["steps"], 1):
                jobs = [(p, n, inv, False, f) for n, inv, f in table[p]] + [("*", n, inv, True, f) for n, inv, f in common]
                for scope, name, inv, is_common, fn in jobs:
                    req = copy.deepcopy(step["expected_request"])
                    mutated = fn(case, step, req) if is_common else (req if fn(req) else None)
                    if mutated is None:
                        continue
                    hit = stats[(scope, name, inv)]
                    hit[0] += 1
                    found = {v[0] for v in check_request(case, step, mutated)}
                    if inv in found:
                        hit[1] += 1
                    else:
                        failures += 1
                        print(f"  [漏报] {case['id']}/{p}/step-{k} 「{name}」应触发 {inv}，实际 {sorted(found) or '无'}")
    prefix = prefix_negatives(cases)
    failures += prefix[0]
    for (scope, name, inv), (applied, caught) in stats.items():
        print(f"  {scope:9} {inv:3} {name}：应用 {applied} 次，抓到 {caught} 次")
        if applied == 0:
            failures += 1
            print("    ^ 没有任何样例能用上这个反例，样例集覆盖不够")
    print(f"  {'*':9} C3  前缀被改：应用 {prefix[1]} 次，抓到 {prefix[2]} 次")
    if prefix[1] == 0:
        failures += 1
    seen = {inv for (_, _, inv), (applied, _) in stats.items() if applied} | {"C3"}
    missing = set(INVARIANTS) - seen
    if missing:
        print(f"  未被反例覆盖的不变量：{sorted(missing)}")
        failures += len(missing)
    print(f"negatives：{len(stats) + 1} 种反例，{failures} 处漏报或未覆盖")
    return failures


def prefix_negatives(cases):
    failures = applied = caught = 0
    for case in cases:
        for p, track in case["tracks"].items():
            steps = track["steps"]
            for prev, step in zip(steps, steps[1:], strict=False):
                if step["cache"] != "prefix-reuse":
                    continue
                req = copy.deepcopy(step["expected_request"])
                items = req[HISTORY_KEY[p]]
                if not items:
                    continue
                items[0] = {"role": "user", "content": "tampered"} if p != "gemini" else {"role": "user", "parts": [{"text": "tampered"}]}
                applied += 1
                if check_prefix(p, step, prev["expected_request"], req):
                    caught += 1
                else:
                    failures += 1
                    print(f"  [漏报] {case['id']}/{p} 前缀被改未被发现")
    return failures, applied, caught


# ---------- 检查某个实现的实际输出 ----------


def run_verify(cases, directory: Path, allow_missing: bool) -> int:
    bad = missing = checked = 0
    for case in cases:
        for p, track in case["tracks"].items():
            prev_req = None
            for k, step in enumerate(track["steps"], 1):
                path = directory / case["id"] / p / f"step-{k}.request.json"
                if not path.exists():
                    missing += 1
                    prev_req = None
                    continue
                req = json.loads(path.read_text(encoding="utf-8"))
                checked += 1
                errs = check_request(case, step, req)
                if prev_req is not None:
                    errs += check_prefix(p, step, prev_req, req)
                decoded = path.with_name(f"step-{k}.decoded.json")
                if decoded.exists() and json.loads(decoded.read_text(encoding="utf-8")) != step["decoded"]:
                    errs.append(("C2", "解码后的中立消息与 decoded 不一致"))
                for inv, msg in errs:
                    print(f"  [{inv}] {case['id']}/{p}/step-{k}: {msg}")
                    bad += 1
                prev_req = req
    print(f"verify：检查 {checked} 份请求，缺 {missing} 份，{bad} 处违反")
    return bad + (0 if allow_missing else missing)


def main(argv=None) -> int:
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("selfcheck", "negatives", "all", "invariants"):
        sub.add_parser(name)
    v = sub.add_parser("verify")
    v.add_argument("actual", type=Path, help="<目录>/<样例>/<厂商>/step-<n>.request.json")
    v.add_argument("--allow-missing", action="store_true")
    args = ap.parse_args(argv)
    if args.cmd == "invariants":
        for k, text in INVARIANTS.items():
            print(f"| {k} | {text} |")
        return 0
    cases = load_cases()
    if not cases:
        print("没有找到样例")
        return 1
    if args.cmd == "verify":
        return 1 if run_verify(cases, args.actual, args.allow_missing) else 0
    bad = 0
    if args.cmd in ("selfcheck", "all"):
        bad += run_selfcheck(cases)
    if args.cmd in ("negatives", "all"):
        bad += run_negatives(cases)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
