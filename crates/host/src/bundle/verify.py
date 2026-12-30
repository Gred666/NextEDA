#!/usr/bin/env python3
"""核对 NextEDA 交付包：文件有没有少、多、改过，是谁签的。

只用 Python 3.8 以上自带的库，不联网，不需要 NextEDA：

    python verify.py                     核对这个文件所在的文件夹
    python verify.py 交付包.zip          核对没解压的包
    python verify.py --expect-key 1234567890abcdef [文件夹或 zip]

不给 --expect-key，只能说明包没有坏：换一把密钥重签一遍，照样核得过。
要确认是谁交付的，请对方用别的途径（电话、当面）告诉你密钥编号。
这个脚本也在包里，不放心就从 NextEDA 的仓库另外拿一份：
https://github.com/Gred666/NextEDA/blob/main/crates/host/src/bundle/verify.py
"""

import argparse
import base64
import hashlib
import json
import os
import sys
import zipfile

ENVELOPE = "MANIFEST.dsse.json"
MANIFEST = "MANIFEST.json"
PAYLOAD_TYPE = "application/vnd.in-toto+json"
STATEMENT = "https://in-toto.io/Statement/v1"
PREDICATE = "https://github.com/Gred666/NextEDA/evidence/delivery/v1"
# What Finder and Explorer leave in a folder somebody only looked at.
NOT_OURS = {".DS_Store", "Thumbs.db", "desktop.ini"}

# Ed25519, RFC 8032 section 6.
P = 2**255 - 19
L = 2**252 + 27742317777372353535851937790883648493
D = -121665 * pow(121666, P - 2, P) % P
ROOT = pow(2, (P - 1) // 4, P)


def add(p, q):
    a = (p[1] - p[0]) * (q[1] - q[0]) % P
    b = (p[1] + p[0]) * (q[1] + q[0]) % P
    c = 2 * p[3] * q[3] * D % P
    d = 2 * p[2] * q[2] % P
    e, f, g, h = b - a, d - c, d + c, b + a
    return (e * f % P, g * h % P, f * g % P, e * h % P)


def multiply(k, p):
    out = (0, 1, 1, 0)
    while k > 0:
        if k & 1:
            out = add(out, p)
        p = add(p, p)
        k >>= 1
    return out


def same(p, q):
    return (p[0] * q[2] - q[0] * p[2]) % P == 0 and (p[1] * q[2] - q[1] * p[2]) % P == 0


def point(raw):
    y = int.from_bytes(raw, "little")
    sign, y = y >> 255, y & (2**255 - 1)
    if len(raw) != 32 or y >= P:
        return None
    x2 = (y * y - 1) * pow(D * y * y + 1, P - 2, P) % P
    x = pow(x2, (P + 3) // 8, P)
    if (x * x - x2) % P != 0:
        x = x * ROOT % P
    if (x * x - x2) % P != 0 or (x == 0 and sign):
        return None
    if x & 1 != sign:
        x = P - x
    return (x, y, 1, x * y % P)


BASE = point((4 * pow(5, P - 2, P) % P).to_bytes(32, "little"))
NEUTRAL = (0, 1, 1, 0)


def signed_by(key, message, signature):
    a, r = point(key), point(signature[:32])
    s = int.from_bytes(signature[32:], "little")
    # A key of small order would sign anything.
    if a is None or r is None or len(signature) != 64 or s >= L or same(multiply(8, a), NEUTRAL):
        return False
    h = int.from_bytes(hashlib.sha512(signature[:32] + key + message).digest(), "little") % L
    return same(multiply(s, BASE), add(r, multiply(h, a)))


class Folder:
    def __init__(self, root):
        self.root = root

    def names(self):
        for folder, folders, files in os.walk(self.root):
            linked = [d for d in folders if os.path.islink(os.path.join(folder, d))]
            for name in files + linked:
                yield os.path.relpath(os.path.join(folder, name), self.root).replace(os.sep, "/")

    def open(self, name):
        path = os.path.join(self.root, *name.split("/"))
        if os.path.islink(path):
            raise ValueError("是一个链接")
        return open(path, "rb")


class Archive:
    def __init__(self, path):
        self.zip = zipfile.ZipFile(path)

    def names(self):
        return [i.filename for i in self.zip.infolist() if not i.is_dir()]

    def open(self, name):
        return self.zip.open(name)


def sha256(stream):
    out = hashlib.sha256()
    with stream:
        for chunk in iter(lambda: stream.read(1 << 20), b""):
            out.update(chunk)
    return out.hexdigest()


def statement(raw):
    """What was signed and the signer's short key id; raises when the signature does not hold."""
    envelope = json.loads(raw)
    payload = base64.b64decode(envelope["payload"], validate=True)
    said = json.loads(payload)
    key = bytes.fromhex(said["predicate"]["signer"])
    key_id = hashlib.sha256(b"nexteda-ed25519-keyid-v1\0" + key).hexdigest()[:16]
    kind = PAYLOAD_TYPE.encode()
    message = b"DSSEv1 %d %s %d %s" % (len(kind), kind, len(payload), payload)
    signatures = [base64.b64decode(s["sig"], validate=True) for s in envelope["signatures"]]
    if envelope["payloadType"] != PAYLOAD_TYPE or not any(signed_by(key, message, s) for s in signatures):
        raise ValueError("签名对不上")
    if said["_type"] != STATEMENT or said["predicateType"] != PREDICATE:
        raise ValueError("签的不是一份交付")
    return said, key_id


def check(package, expect_key):
    """Everything wrong with the package, the signer's key id and the signed manifest."""
    names = sorted(n for n in package.names() if n.split("/")[-1] not in NOT_OURS)
    if ENVELOPE not in names:
        return ["没有签名：缺 %s" % ENVELOPE], None, None
    try:
        with package.open(ENVELOPE) as f:
            said, key_id = statement(f.read())
        listed = {s["name"]: s["digest"]["sha256"] for s in said["subject"]}
    except (ValueError, KeyError, TypeError, AttributeError) as err:
        return ["签名不成立：%s" % err], None, None
    problems = []
    if expect_key and expect_key.lower() != key_id:
        problems.append("不是约定的人签的：密钥编号是 %s，不是 %s" % (key_id, expect_key))
    problems += ["多出来的文件：%s" % n for n in names if n not in listed and n != ENVELOPE]
    problems += ["同名的文件不止一个：%s" % n for n in sorted({n for n in names if names.count(n) > 1})]
    if MANIFEST not in listed:
        problems.append("签名里没有清单 %s" % MANIFEST)
    present = set(names)
    for name in sorted(listed):
        if name not in present:
            problems.append("少了文件：%s" % name)
            continue
        try:
            if sha256(package.open(name)) != listed[name]:
                problems.append("改过：%s" % name)
        except (OSError, ValueError, zipfile.BadZipFile) as err:
            problems.append("读不了：%s（%s）" % (name, err))
    if problems:
        return problems, key_id, None
    with package.open(MANIFEST) as f:
        return problems, key_id, json.loads(f.read())


def summary(manifest):
    """What the conclusions in the signed manifest come to. A sound package can hold a failed board."""
    counts = {"pass": 0, "fail": 0, "open": 0, "stale": 0, "archived": 0}
    for e in manifest.get("evidence", []):
        if e.get("archived"):
            counts["archived"] += 1
        elif e.get("stale"):
            counts["stale"] += 1
        else:
            counts[e["verdict"] if e.get("verdict") in ("pass", "fail") else "open"] += 1
    return counts


def main():
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8", errors="replace")
    here = os.path.dirname(os.path.abspath(__file__))
    ask = argparse.ArgumentParser(description="核对 NextEDA 交付包")
    ask.add_argument("package", nargs="?", default=here, help="解压后的文件夹，或没解压的 zip")
    ask.add_argument("--expect-key", metavar="编号", help="对方告诉你的密钥编号")
    ask.add_argument("--json", action="store_true", help="给程序看的结果")
    asked = ask.parse_args()
    try:
        package = Folder(asked.package) if os.path.isdir(asked.package) else Archive(asked.package)
    except (OSError, zipfile.BadZipFile) as err:
        ask.error("打不开 %s：%s" % (asked.package, err))
    problems, key_id, manifest = check(package, asked.expect_key)
    counts = summary(manifest) if manifest else None
    if asked.json:
        said = {"ok": not problems, "problems": problems, "keyId": key_id,
                "signerConfirmed": bool(asked.expect_key and not problems), "conclusions": counts,
                "leftOut": manifest.get("leftOut", []) if manifest else None}
        print(json.dumps(said, ensure_ascii=False, indent=2))
        return 1 if problems else 0
    if problems:
        print("对不上，不要用这个包：")
        for problem in problems:
            print("  " + problem)
        return 1
    print("文件齐全，和签名时一样。")
    if asked.expect_key:
        print("是约定的密钥签的：%s" % key_id)
    else:
        print("签名的密钥编号：%s。没有和对方对过，只能说明包没坏，不能说明是谁给的。" % key_id)
    for left in manifest.get("leftOut", []):
        print("工程里有，包里没有：%s（%s 个文件）" % (left.get("path"), left.get("files")))
    print("里面的检查结论：通过 {pass}，没过 {fail}，没定论 {open}，过期 {stale}，已代替或作废 {archived}。".format(**counts))
    return 0


if __name__ == "__main__":
    sys.exit(main())
