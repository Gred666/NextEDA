"""Read-only helpers for the Resonance review pilot. No review or merge credentials required."""
import argparse
import json
import re
import subprocess
import sys

REPO = "Gred666/Resonance"
ROUTES = {"claude": ("antigravity", "codex"), "codex": ("claude", "antigravity"),
          "antigravity": ("codex", "claude")}
# The initial reuse case covers only CI inputs for the Rust skeleton.
UNRELATED_CANDIDATES = {"README.md", "docs/验收表.md"}


def output(*args):
    return subprocess.check_output(args, encoding="utf-8", timeout=45).strip()


def queue(prs):
    by_base = {}
    for pr in prs:
        if not pr["isCrossRepository"]:
            by_base.setdefault(pr["baseRefName"], []).append(pr)

    def successors(pr, seen):
        ids = set()
        for child in by_base.get(pr["headRefName"], []):
            n = child["number"]
            if n not in seen:
                ids.add(n)
                ids.update(successors(child, seen | {n}))
        return ids

    rows = []
    for pr in prs:
        labels = {label["name"] for label in pr["labels"]}
        waiting = []
        if pr["isDraft"]:
            waiting.append("草稿")
        if pr["baseRefName"] != "main":
            waiting.append("等父项")
        if pr["mergeable"] != "MERGEABLE":
            waiting.append("冲突或集成未知")
        if "blocked" in labels:
            waiting.append("待作者/待证，见 PR")
        seats = sorted(label[7:] for label in labels if label.startswith("review:"))
        if pr["isCrossRepository"] or not seats:
            waiting.append("核实责任人")
        n = pr["number"]
        count = 0 if pr["isCrossRepository"] else len(successors(pr, {n}))
        rows.append((bool(waiting), -count, pr["createdAt"], n,
                     {"pr": n, "head": pr["headRefOid"], "unlocks": count,
                      "requested": seats, "status": waiting or ["可请求接单"]}))
    return [row[-1] for row in sorted(rows)]


def response(writer, eligible, *, critical, minutes, unavailable, transferred, ack):
    """One seat, one choice. Operator verifies eligibility, load and active minutes."""
    primary, backup = ROUTES[writer]
    if ack:
        assigned = backup if transferred else primary
        return "已接单" if ack == assigned and ack in eligible else "交用户核对回执"
    if transferred:
        return "候补到期，交用户" if minutes >= (15 if critical else 30) else "等候补回执"
    if unavailable or minutes >= (15 if critical else 30):
        return backup if backup in eligible else "无合格候补，交用户"
    if primary not in eligible:
        return "交用户核实专业席位"
    return "核查首选回执" if critical and minutes >= 10 else primary


def integration_changes(tested, base, head):
    """Compare two actual trees. All three inputs are immutable commit IDs."""
    if not all(re.fullmatch("[0-9a-f]{40}", value) for value in (tested, base, head)):
        raise ValueError("请输入三个完整提交 SHA")
    parents = output("git", "show", "-s", "--format=%P", tested).split()
    if len(parents) != 2 or parents[1] != head:
        raise ValueError("旧测试提交没有绑定当前 head，需复验实际差异")
    tree = output("git", "merge-tree", "--write-tree", base, head)
    changed = git_paths(tested, tree)
    overlap = changed & git_paths(parents[0] + "..." + head)
    return {"base": base, "head": head, "tested": tested, "tree": tree,
            "changed": sorted(changed), "overlap": sorted(overlap),
            "candidate": not overlap and changed <= UNRELATED_CANDIDATES}


def git_paths(*revisions):
    # -z preserves filenames with whitespace; do not strip the returned paths.
    data = subprocess.check_output(["git", "diff", "--no-renames", "--name-only", "-z",
                                    *revisions, "--"], timeout=45)
    return set(data.decode("utf-8").split("\0")) - {""}


def missing(head, tree, writers, required, receipts, assigned):
    """Check versions of operator-authenticated receipts, never author-supplied PR text."""
    gaps = []
    for key in sorted(required):
        row = receipts.get(key, {})
        if (row.get("head") != head or row.get("tree") != tree or
                not row.get("source") or row.get("result") != "通过"):
            gaps.append(key)
        elif key.startswith("review/") and (not assigned.get(key) or row.get("reviewer") != assigned[key] or row["reviewer"] in writers):
            gaps.append(key)
    reviewers = [receipts.get(k, {}).get("reviewer") for k in required if k.startswith("review/")]
    if len(reviewers) > 1 and len(set(reviewers)) != len(reviewers):
        gaps.append("独立消费端席位重复")
    return gaps


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("queue")
    reuse = commands.add_parser("compare")
    for arg in ("tested", "base", "head"):
        reuse.add_argument(arg)
    route = commands.add_parser("dispatch", help="普通席位的只读建议，消费端和实机资格由协调者核对")
    route.add_argument("writer", choices=ROUTES)
    route.add_argument("--eligible", nargs="+", choices=ROUTES, required=True)
    route.add_argument("--critical", action="store_true")
    route.add_argument("--minutes", type=int, required=True, help="本次分派后的活跃分钟")
    route.add_argument("--unavailable", action="store_true", help="首选已确认缺额度或满载")
    route.add_argument("--transferred", action="store_true")
    route.add_argument("--ack", choices=ROUTES)
    audit = commands.add_parser("audit", help="比对独立协调者本地记录，见验证文档")
    audit.add_argument("record", type=argparse.FileType("r", encoding="utf-8-sig"))
    args = parser.parse_args()
    if args.command == "queue":
        fields = "number,headRefOid,headRefName,baseRefName,isCrossRepository,isDraft,mergeable,labels,createdAt"
        prs = json.loads(output("gh", "pr", "list", "--repo", REPO, "--state", "open",
                                "--limit", "101", "--json", fields))
        if len(prs) > 100:
            parser.error("队列超出试点的 100 项采样上限")
        result = queue(prs)
    elif args.command == "dispatch":
        if args.minutes < 0:
            parser.error("活跃分钟须为非负数")
        result = response(args.writer, set(args.eligible) - {args.writer}, critical=args.critical,
                          minutes=args.minutes, unavailable=args.unavailable,
                          transferred=args.transferred, ack=args.ack)
    elif args.command == "compare":
        result = integration_changes(args.tested, args.base, args.head)
    else:
        record = json.load(args.record)
        head, tree = record["head"], record["tree"]
        writers, required = set(record["writers"]), set(record["required"])
        if not all(re.fullmatch("[0-9a-f]{40}", x) for x in (head, tree)) or not writers:
            parser.error("缺少完整版本或写者")
        if not all(any(k.startswith(prefix) for k in required) for prefix in ("review/", "ci/")):
            parser.error("缺审查席位或 CI 清单")
        gaps = missing(head, tree, writers, required, record["receipts"], record["assigned"])
        result = {"gaps": gaps, "status": "待证" if gaps else "版本齐，由独立会话核实最终条件"}
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return int(bool(gaps))
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return int(args.command == "compare" and not result["candidate"])


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    try:
        sys.exit(main())
    except (ValueError, KeyError, TypeError, OSError, subprocess.SubprocessError) as exc:
        sys.exit(str(exc))
