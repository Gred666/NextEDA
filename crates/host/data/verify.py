#!/usr/bin/env python3
"""核对 NextEDA 交付包。只用 Python 3.8 以上自带的库，不联网，不改任何文件。

用法：
    python verify.py 交付包.zip
    python verify.py 解压后的文件夹        （不写就是这个脚本所在的文件夹）

退出码：0 都对得上，1 有对不上的，2 打不开。

能查出来的：包里哪个文件被改过、少了、多了；结论清单和原始记录是否一致；记录被删过、挪过、
插过没有；每条“通过”有没有出处，出处的原始文件还在不在、对不对；结论说的是不是包里这一版文件。

查不出来的：是谁打的包。有人可以把整个包连同清单重做一份。所以请把下面打印的清单 SHA-256，
和对方用别的办法（电话、合同、邮件）告诉你的那一串比一下，一样才是对方给你的那个包。
"""

import hashlib
import json
import os
import re
import sys
import zipfile
import zlib
from collections import Counter
from pathlib import Path

LOG = "evidence/evidence.jsonl"
STATEMENTS = "evidence/statements.jsonl"
MANIFEST = "MANIFEST.json"
SOURCES = {
    "tool": "工具检查",
    "datasheet": "手册原文",
    "measurement": "仪器实测",
    "user": "用户确认",
    "inference": "模型推断，没有验证",
    "unverified": "没有验证",
}
RUN = re.compile(r"nexteda://run/([A-Za-z0-9_-]+)/([A-Za-z0-9_-]+)/\Z")
# 宿主写进记录、但不属于结论本身的几项。
LINK = {"schemaVersion", "log", "prev", "keyId", "mac"}
# 打包时算出来、原始记录里没有的几项。
JUDGED = {
    "stale",
    "staleReasons",
    "fallbackReason",
    "filesChangedObjectsUnchanged",
    "fromEarlierDesign",
    "objectsPending",
    "sourceUnverified",
    "integrity",
    "originals",
    "confirmation",
}
# 认不出的记录，NextEDA 不把它自称的这几项当真，清单里的和原文不同。
CLAIMS = {"verdict", "source", "confirmedVia"}
NOT_SURE = {
    "beforeMarks": "早于防改记录，没法知道后来有没有被改过，不算数",
    "otherKey": "是另一台电脑记的，打包的电脑核不了，不算数",
    "newer": "是更新版的 NextEDA 记的，打包的那一版不认识，不算数",
}
# 打开这些文件夹时系统自己放进去的。
BY_THE_SYSTEM = {".DS_Store", "Thumbs.db", "desktop.ini"}
ANOTHER_VERSION = "说的是另一版文件，打包时却没标过期："
UNREADABLE = (OSError, RuntimeError, EOFError, zipfile.BadZipFile, zlib.error)
MALFORMED = (ValueError, KeyError, TypeError, AttributeError, IndexError)


class Folder:
    def __init__(self, root):
        self.root, self.names, self.wrong = root, set(), []
        for folder, inner, files in os.walk(root):
            here = Path(folder)
            for name in inner + files:
                path = here / name
                shown = path.relative_to(root).as_posix()
                if path.is_symlink():
                    self.wrong.append(f"是个链接，不是文件：{shown}")
                elif name in files and name not in BY_THE_SYSTEM:
                    self.names.add(shown)

    def open(self, name):
        return open(self.root / name, "rb")


class Archive:
    def __init__(self, path):
        self.zip = zipfile.ZipFile(path)
        infos = [i for i in self.zip.infolist() if not i.is_dir()]
        self.names = {i.filename for i in infos}
        # 同名的两份，解压软件和这个脚本可能各看各的；Windows 上只差大小写的也会互相盖掉。
        times = Counter(i.filename.casefold() for i in infos)
        self.wrong = [
            f"包里有两份同名文件：{n}" for n in sorted(self.names) if times[n.casefold()] > 1
        ]
        # filename 已经被 Python 改过写法，要看包里原来写的。
        self.wrong += [
            f"路径会跑出包外，不要解压：{i.orig_filename}"
            for i in self.zip.infolist()
            if escapes(i.orig_filename)
        ]

    def open(self, name):
        return self.zip.open(name)


def escapes(name):
    return bool(re.search(r"^/|^[A-Za-z]:|\\|\0|(^|/)\.\.(/|$)", name))


def say(line=""):
    """包里的文字原样打出来，但不许它自己换行、改颜色，装成这个脚本说的话。"""
    shown = (c if c.isprintable() or c == "\u3000" else "\ufffd" for c in line)
    print("".join(shown))


def parse(data):
    """同一项写了两遍的不收：不同的软件会各取一个。"""

    def once(pairs):
        if len(dict(pairs)) < len(pairs):
            raise ValueError("同一项写了两遍")
        return dict(pairs)

    return json.loads(data.decode("utf-8"), object_pairs_hook=once)


def sha256(package, name):
    digest = hashlib.sha256()
    with package.open(name) as file:
        for block in iter(lambda: file.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def read(package, name):
    with package.open(name) as file:
        return file.read()


def lines_of(data):
    """第几行和它的内容，空行不算。"""
    data = data[3:] if data.startswith(b"\xef\xbb\xbf") else data
    lines = (line.strip(b" \t\r\n\x0c") for line in data.split(b"\n"))
    return [(number, line) for number, line in enumerate(lines, 1) if line]


def check_files(package, files, problems):
    """清单和包里的文件互相对得上。返回每个文件现在的哈希。"""
    problems += package.wrong
    now = {}
    for name, expected in sorted(files.items()):
        if name not in package.names:
            problems.append(f"少了文件：{name}")
            continue
        try:
            now[name] = sha256(package, name)
        except UNREADABLE as error:
            problems.append(f"文件读不出来：{name}（{error}）")
            continue
        if now[name] != expected:
            problems.append(f"文件被改过：{name}")
    for name in sorted(package.names - set(files) - {MANIFEST}):
        problems.append(f"多出来的文件，清单里没有：{name}")
    return now


def check_log(data, conclusions, problems):
    """原始记录一条接一条，而且就是清单里的那些结论。"""
    before, records = hashlib.sha256(b"").hexdigest(), {}
    for number, line in lines_of(data):
        try:
            record = parse(line)
        except (ValueError, RecursionError):
            record = None
        if not isinstance(record, dict) or not isinstance(record.get("id"), int):
            problems.append(f"原始记录第 {number} 行读不出来")
        else:
            # 没有 prev 的是早于防改记录的旧结论，前后接不接得上没法查。
            if "prev" in record and record["prev"] != before:
                problems.append(f"原始记录第 {number} 行和上一行接不上：前面有记录被改、被删或被插进来")
            records.setdefault(record["id"], []).append(record)
        before = hashlib.sha256(line).hexdigest()
    for shown in conclusions:
        same = [r for r in records.get(shown.get("id"), []) if matches(r, shown)]
        if not same:
            problems.append(f"#{shown.get('id')} 和原始记录里写的不一样")
        else:
            records[shown.get("id")].remove(same[0])
    left = [i for i, some in records.items() for _ in some]
    if left:
        problems.append(f"原始记录里有 {len(left)} 条不在清单里")


def matches(record, shown):
    integrity = shown.get("integrity")
    listed = record.keys() - LINK
    if integrity:
        # 打包的那一版不认识的项，它不列。
        listed &= shown.keys()
    if integrity in ("altered", "otherKey"):
        listed -= CLAIMS
    added = shown.keys() - record.keys() - JUDGED - (CLAIMS if integrity else set())
    return not added and all(shown.get(k) == record[k] for k in listed)


def runs_of(conclusion):
    """它背后的每次运行，和记结论时的回执哈希；更早几步的没有记哈希，是 None。"""
    runs = dict.fromkeys(conclusion.get("runs", []))
    runs.update((q["run"], q["receiptSha256"]) for q in conclusion.get("quotes", []))
    if conclusion.get("run"):
        runs[conclusion["run"]["uri"]] = conclusion["run"]["receiptSha256"]
    return runs


def origin(conclusion, hashes, package):
    """这条结论的出处有什么不对。没有就是空的。"""
    if conclusion.get("integrity"):
        return [NOT_SURE.get(conclusion["integrity"], "不是 NextEDA 写的，或者后来被改过，不算数")]
    if conclusion.get("sourceUnverified"):
        return ["没有核过出处"]
    wrong, runs = [], runs_of(conclusion)
    source = conclusion["source"]
    if source in ("tool", "datasheet") and conclusion["verdict"] == "pass" and not runs:
        wrong.append("没有写是哪次运行得出的")
    if source in ("measurement", "user") and not conclusion.get("confirmedVia"):
        wrong.append("没有人确认过")
    for uri, noted in runs.items():
        at = RUN.match(uri)
        name = at and f"evidence/receipts/{at[1]}/{at[2]}.json"
        if name not in hashes:
            wrong.append("运行回执不在包里")
        elif noted and hashes[name] != noted:
            wrong.append("运行回执和记结论时的不一样")
        else:
            receipt = parse(read(package, name))
            if noted and receipt.get("outcome") != "ok":
                wrong.append("那次运行没有成功")
            wrong += originals(receipt, at, hashes)
    return wrong


def originals(receipt, at, hashes):
    """一份回执里写的答复和产物都在，内容没变。"""
    wrong = []
    here = {
        f"evidence/runs/{at[1]}/{at[2]}/{o['path']}": o["sha256"]
        for o in receipt.get("outputs", [])
    }
    result = receipt.get("result") or {}
    if result.get("kept"):
        here[f"evidence/receipts/{at[1]}/{at[2]}.result.json"] = result["sha256"]
    for name, expected in here.items():
        if name not in hashes:
            wrong.append(f"原始文件不在包里：{name}")
        elif hashes[name] != expected:
            wrong.append(f"原始文件被改过：{name}")
    return wrong


def version(conclusion, hashes):
    """结论当时看的文件，是不是包里这一版。"""
    bound = conclusion.get("boundFiles", {})
    inside = {n: h for n, h in bound.items() if n in hashes}
    if bound and not inside:
        return False, "它说的文件一个都不在包里，没法对照"
    if conclusion.get("stale") or conclusion.get("fromEarlierDesign"):
        return False, "已过期，之后没有重做"
    # 文件改了，但它说的那几个对象没变，打包时逐个比过。
    same = conclusion.get("filesChangedObjectsUnchanged", [])
    other = sorted(n for n, h in inside.items() if hashes[n] != h and n not in same)
    if other:
        return False, ANOTHER_VERSION + "、".join(other)
    if len(inside) < len(bound):
        missing = sorted(set(bound) - set(inside))
        return True, "这些文件不在包里，没法对照：" + "、".join(missing)
    return True, ""


def check_statements(data, conclusions, problems):
    """in-toto 那一份说的和清单里的一样。"""
    shown = {c["id"]: c for c in conclusions if not c.get("integrity")}
    for number, line in lines_of(data):
        try:
            statement = parse(line)
            about = statement["predicate"]
            conclusion = shown[about["nextedaConclusion"]["id"]]
            files = {s["name"]: s["digest"]["sha256"] for s in statement["subject"]}
            verdict = {"PASSED": "pass", "FAILED": "fail"}[about["result"]]
        except (*MALFORMED, RecursionError):
            problems.append(f"{STATEMENTS} 第 {number} 行对不上任何结论")
            continue
        same = (files, verdict) == (conclusion["boundFiles"], conclusion["verdict"])
        if not same or about["nextedaConclusion"]["source"] != conclusion["source"]:
            problems.append(f"{STATEMENTS} 第 {number} 行和 #{conclusion['id']} 说的不一样")


def confirmed(conclusion):
    if not conclusion.get("confirmedVia"):
        return []
    return [f"{conclusion['confirmedVia']} 说用户确认过。这个名字是它自己报的，核实不了"]


def report(conclusion, hashes, package, problems):
    """打印一条结论，返回它算不算数。"""
    verdict, source = conclusion["verdict"], conclusion["source"]
    wrong = origin(conclusion, hashes, package)
    current, note = version(conclusion, hashes)
    checked = source not in ("inference", "unverified")
    counts = verdict == "pass" and checked and not wrong and current
    word = {"pass": "通过", "fail": "没过"}.get(verdict, "没有结论")
    mark = "算数" if counts else "不算" if verdict == "pass" else "    "
    say(f"[{mark}] #{conclusion['id']} {conclusion['subject']}：{word}（{SOURCES.get(source, source)}）")
    for line in confirmed(conclusion) + wrong + ([note] if note else []):
        say(f"        {line}")
    # 打包时就说明过的缺失不是这个包被动过。
    originals = conclusion.get("originals") or {}
    known = conclusion.get("integrity") or conclusion.get("sourceUnverified") or originals.get("note")
    if note.startswith(ANOTHER_VERSION):
        problems.append(f"#{conclusion['id']}：{note}")
    if wrong and not known:
        problems.append(f"#{conclusion['id']}：{wrong[0]}")
    return counts


def load(where):
    package = Folder(where) if where.is_dir() else Archive(where)
    raw = read(package, MANIFEST)
    manifest = parse(raw)
    files, conclusions = manifest["files"], manifest["evidence"]
    if not all(isinstance(h, str) for h in files.values()):
        raise ValueError("清单里的文件哈希写得不对")
    if not all(isinstance(c["id"], int) for c in conclusions):
        raise ValueError("清单里的结论写得不对")
    return package, raw, manifest, files, conclusions


def main(where):
    try:
        package, raw, manifest, files, conclusions = load(Path(where))
    except (*MALFORMED, *UNREADABLE) as error:
        say(f"打不开：{where}（{error}）。要给交付包 ZIP，或它解压后的文件夹。")
        return 2
    problems = []
    hashes = check_files(package, files, problems)
    # 读不出来的，上面已经说过。
    log = read(package, LOG) if LOG in hashes else b""
    check_log(log, conclusions, problems)
    if STATEMENTS in hashes:
        check_statements(read(package, STATEMENTS), conclusions, problems)

    say(f"清单 {MANIFEST} 的 SHA-256：{hashlib.sha256(raw).hexdigest()}")
    say("请和对方另外告诉你的那一串比一下。")
    say()
    good = 0
    for conclusion in conclusions:
        try:
            good += report(conclusion, hashes, package, problems)
        except (*MALFORMED, RecursionError):
            problems.append(f"#{conclusion['id']} 写得不对，读不懂")
    say()
    say(f"{len(conclusions)} 条结论，{good} 条“通过”算数。{len(files)} 个文件。")
    for line in manifest.get("logProblems") or []:
        say(f"打包时 NextEDA 已发现：{line}")
    if problems:
        say()
        say(f"有 {len(problems)} 处对不上：")
        for line in problems:
            say(f"  - {line}")
        return 1
    say("包里的文件、记录和出处都对得上。")
    return 0


if __name__ == "__main__":
    sys.stdout.reconfigure(errors="replace")
    if len(sys.argv) > 2 or sys.argv[1:2] in (["-h"], ["--help"]):
        print(__doc__)
        sys.exit(2)
    sys.exit(main(sys.argv[1] if len(sys.argv) == 2 else Path(__file__).resolve().parent))
