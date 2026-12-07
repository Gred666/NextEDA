"""Control-repository entry point. Only the publish command touches Checks."""

import argparse
import base64
import json
import os
import subprocess
import tempfile
from pathlib import Path

from ci import inventory, recipes
from gate import HERE, REPO, REPO_ID, decode, evaluate, git, oid, require

CHECK = "review-gate"
FORMATTER = "2f42ca059eeecdd462907424adb61c75263d9a2f"


def api(path, *, method="GET", payload=None):
    cmd = ["gh", "api", "--method", method, f"repos/{REPO}/{path}"]
    if payload is not None:
        cmd += ["--input", "-"]
    return decode(
        subprocess.check_output(cmd, input=json.dumps(payload).encode() if payload else None, timeout=45)
    )


def current(number):
    pr = api(f"pulls/{number}")
    require(pr["base"]["repo"]["id"] == pr["head"]["repo"]["id"] == REPO_ID, "wrong source repository")
    base = oid(api("git/ref/heads/main")["object"]["sha"])
    head = oid(pr["head"]["sha"])
    merge = oid(pr["merge_commit_sha"])
    remote = api(f"git/commits/{merge}")
    require([p["sha"] for p in remote["parents"]] == [base, head], "stale remote test merge")
    return {
        "repo": REPO_ID,
        "pr": number,
        "base": base,
        "head": head,
        "merge": merge,
        "target": pr["base"]["ref"],
        "branch": pr["head"]["ref"],
        "title": pr["title"],
        "body": pr["body"] or "",
        "ready": pr["state"] == "open" and not pr["draft"] and pr["mergeable"] is True,
    }


def native_checks(repo, state):
    # The independent matrix also runs the registered recipes on the exact current merge.
    # Job names or comments alone cannot stand in for a successful run of the registered workflow.
    expected = {
        "rust": {"core (ubuntu-latest)", "core (windows-latest)"},
        "sidecar": {"sidecar (ubuntu-latest)", "sidecar (windows-latest)"},
        "format": {"标题和提交 trailer"},
        "flow": {"协作规程回放"},
        "gate": {"test"},
    }
    page = api(f"actions/runs?event=pull_request&head_sha={state['head']}&per_page=100")
    require(page["total_count"] <= 100, "ambiguous native run history")
    for workflow, groups in inventory(repo, state["merge"]).items():
        path = ".github/workflows/" + workflow
        names = set().union(*(expected.get(group, set()) for group in groups))
        require(names, f"missing trusted CI job mapping: {path}")
        runs = [
            r
            for r in page["workflow_runs"]
            if r["path"] == path
            and r["head_sha"] == state["head"]
            and r["head_branch"] == state["branch"]
            and r["event"] == "pull_request"
            and r["head_repository"]["id"] == REPO_ID
            and (not r["pull_requests"] or any(p["number"] == state["pr"] for p in r["pull_requests"]))
        ]
        require(runs, f"missing native run: {path}")
        run = max(runs, key=lambda r: (r["run_number"], r["run_attempt"]))
        require(
            run["status"] == "completed" and run["conclusion"] == "success", f"native CI not green: {path}"
        )
        result = api(f"actions/runs/{run['id']}/attempts/{run['run_attempt']}/jobs?per_page=100")
        require(
            {job["name"] for job in result["jobs"]} == names and len(result["jobs"]) == len(names),
            f"unexpected or missing native CI jobs: {path}",
        )
        require(
            0 < result["total_count"] == len(result["jobs"]) <= 100
            and all(j["status"] == "completed" and j["conclusion"] == "success" for j in result["jobs"]),
            f"native CI job incomplete: {path}",
        )


def configure_state(number, directory):
    state = current(number)
    require(state["ready"] and state["target"] == "main", "PR not ready for integration")
    control = Path.cwd()
    trust = decode((control / "trust.json").read_bytes())
    state["findings"] = decode((control / "findings" / f"{number}.json").read_bytes())
    packet = decode((control / "receipts" / str(number) / (state["head"] + ".json")).read_bytes())
    repo = directory / "target.git"
    subprocess.run(["git", "init", "--quiet", "--bare", str(repo)], check=True)
    git(
        repo,
        "fetch",
        "--quiet",
        "--no-tags",
        f"https://github.com/{REPO}.git",
        f"refs/pull/{number}/merge",
        oid(packet["statement"]["merge"]),
    )
    result = evaluate(repo, state, packet, trust, control / "evidence")
    result["jobs"] = recipes(repo, state["base"], state["merge"])
    native_checks(repo, state)
    # Run the audited formatter from an exact blob, outside the PR tree.
    fmt_path = ".github/scripts/check-pr.sh"
    require(
        git(repo, "rev-parse", state["merge"] + ":" + fmt_path).decode().strip() == FORMATTER,
        "unregistered PR format checker",
    )
    formatter = directory / "check-pr.sh"
    formatter.write_bytes(git(repo, "cat-file", "blob", FORMATTER))
    for args in (
        ["title", state["title"]],
        ["body", state["body"]],
        ["commits", state["base"], state["head"]],
    ):
        subprocess.run(["bash", str(formatter), *args], cwd=repo, check=True, capture_output=True, timeout=30)
    return result


def publish(number, expected, success, *, invalidate=False):
    # Single control workflow and per-PR concurrency. Invalidate the same App-owned check on failure.
    app_id = int(os.environ["GATE_APP_ID"])
    state = current(number)
    require(state["ready"] and state["target"] == "main", "closed, draft or wrong target")
    sha = state["merge"]
    if sha != expected:
        success = False
    result = "success" if success else "failure"
    link = (
        os.environ["GITHUB_SERVER_URL"]
        + "/"
        + os.environ["GITHUB_REPOSITORY"]
        + "/actions/runs/"
        + os.environ["GITHUB_RUN_ID"]
    )
    existing = api(f"commits/{sha}/check-runs?check_name={CHECK}&filter=all&per_page=100")
    require(existing["total_count"] < 100, "ambiguous check history")
    owned = [c for c in existing["check_runs"] if c["app"]["id"] == app_id and c["name"] == CHECK]
    require(len(owned) <= 1, "multiple publisher checks require owner reconciliation")
    data = {
        "name": CHECK,
        "status": "completed",
        "conclusion": result,
        "details_url": link,
        "external_id": f"{REPO_ID}/{number}/{state['base']}/{state['head']}",
        "output": {
            "title": result,
            "summary": f"PR {number}; base {state['base']}; head {state['head']}; integration {sha}",
        },
    }
    if owned:
        receipt = api(f"check-runs/{owned[0]['id']}", method="PATCH", payload=data)
    else:
        receipt = api("check-runs", method="POST", payload={**data, "head_sha": sha})
    require(receipt["app"]["id"] == app_id and receipt["head_sha"] == sha, "unexpected check publisher")
    require(success or invalidate, "gate held")


def control_equivalent(number, comparison):
    # An approval for another PR need not restart this PR's matrix.
    files = comparison.get("files", [])
    if comparison.get("status") != "ahead" or not files or len(files) >= 300:
        return False
    for item in files:
        for path in {item["filename"], item.get("previous_filename", "")}:
            if (
                path == "trust.json"
                or path.startswith((".github/", f"receipts/{number}/"))
                or path == f"findings/{number}.json"
            ):
                return False
            if path.startswith("evidence/") and item["status"] != "added":
                return False
    return True


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["evaluate", "publish", "invalidate"])
    parser.add_argument("pr", type=int)
    args = parser.parse_args()
    os.environ["GIT_NO_REPLACE_OBJECTS"] = "1"
    require(args.pr > 0 and str(args.pr) == os.environ["PR_NUMBER"], "invalid PR")
    control = os.environ["GITHUB_REPOSITORY"]
    require(
        control.lower() != REPO.lower() and os.environ["GITHUB_REF"] == "refs/heads/main",
        "publisher requires isolated control main",
    )
    # Old control runs cannot resurrect an approval after the owner changes policy or packet.
    env = dict(os.environ, GH_TOKEN=os.environ.get("CONTROL_TOKEN") or os.environ["GH_TOKEN"])
    control_info = decode(subprocess.check_output(["gh", "api", f"repos/{control}"], env=env, timeout=30))
    require(
        control_info["id"] == int(os.environ["GITHUB_REPOSITORY_ID"]) != REPO_ID, "wrong control repository"
    )
    tip = decode(
        subprocess.check_output(["gh", "api", f"repos/{control}/git/ref/heads/main"], env=env, timeout=30)
    )["object"]["sha"]
    revision = oid(os.environ["GITHUB_SHA"])
    if tip != revision:
        comparison = decode(
            subprocess.check_output(
                ["gh", "api", f"repos/{control}/compare/{revision}...{oid(tip)}"], env=env, timeout=30
            )
        )
        require(control_equivalent(args.pr, comparison), "superseded control revision")
    if args.mode == "invalidate":
        publish(args.pr, None, False, invalidate=True)
        return
    if args.mode == "publish":
        # The previous read-only job re-evaluated policy, signatures, PR and tree after CI.
        publish(args.pr, os.environ.get("EXPECTED_MERGE"), os.environ["DECISION"] == "success")
        return
    with tempfile.TemporaryDirectory() as tmp:
        result = configure_state(args.pr, Path(tmp))
    require(
        not os.environ.get("TESTED_MERGE") or result["merge"] == os.environ["TESTED_MERGE"],
        "integration changed during CI",
    )
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
        print("merge=" + result["merge"], file=out)
        print("jobs=" + json.dumps(result["jobs"]), file=out)
        print("runner=" + base64.b64encode((HERE / "ci.py").read_bytes()).decode("ascii"), file=out)
    print(json.dumps(result, ensure_ascii=False))


if __name__ == "__main__":
    main()
