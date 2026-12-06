"""Deterministic clean-checkout replay of datasheet benchmark accuracy and cross-check matrices.

Run from ``sidecar/`` using only the Python standard library (no PDFs or ML weights required):

    uv run --locked python -m benchmarks.replay_crosscheck \
      --manifest benchmarks/datasheets.json \
      --audit benchmarks/audit_results.json
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
from typing import Any

from benchmarks.scoring import CellEvalResult, CrossCheckSummary, evaluate_crosscheck

FIVE_PAGE_SUBSET = {
    ("ams1117", 2),
    ("esp32c3_cn", 21),
    ("sht4x", 13),
    ("tps563201", 6),
    ("tpd4e05u06", 7),
}


def validate_audit_against_manifest(
    manifest: dict[str, Any],
    audit: dict[str, Any],
) -> list[dict[str, Any]]:
    """Verify 1:1 alignment between manifest ground truth and committed per-item audit records."""
    manifest_checks: list[dict[str, Any]] = []
    for ds in manifest["datasheets"]:
        for chk in ds["checks"]:
            manifest_checks.append(
                {
                    "id": str(chk["id"]),
                    "datasheet": str(ds["id"]),
                    "page": int(chk["page"]),
                    "category": str(chk["category"]),
                    "expected": str(chk["expected"]),
                    "in_5p_subset": (str(ds["id"]), int(chk["page"])) in FIVE_PAGE_SUBSET,
                }
            )

    items = audit.get("items")
    if not isinstance(items, list):
        raise ValueError("audit_results.json missing 'items' list")
    by_id = {str(item["id"]): item for item in items}
    if len(by_id) != len(items):
        raise ValueError("Duplicate check IDs in audit_results.json")

    expected_ids = [c["id"] for c in manifest_checks]
    if set(by_id) != set(expected_ids):
        missing = sorted(set(expected_ids) - set(by_id))
        extra = sorted(set(by_id) - set(expected_ids))
        raise ValueError(f"Audit ID mismatch: missing={missing}, extra={extra}")

    aligned: list[dict[str, Any]] = []
    for meta in manifest_checks:
        rec = by_id[meta["id"]]
        for field in ("datasheet", "page", "category", "expected", "in_5p_subset"):
            if rec.get(field) != meta[field]:
                raise ValueError(
                    f"Mismatch on {meta['id']}.{field}: audit={rec.get(field)!r} "
                    f"!= manifest={meta[field]!r}"
                )
        for eng, eres in (rec.get("engines") or {}).items():
            if (
                bool(eres["manual_matched"]) != bool(eres["auto_matched"])
                and not str(eres.get("manual_note") or "").strip()
            ):
                raise ValueError(
                    f"Manual override on {meta['id']}/{eng} requires a non-empty manual_note"
                )
        aligned.append(rec)
    return aligned


def _build_eval_results(
    items: list[dict[str, Any]],
    engine: str,
    *,
    manual: bool,
    only_5p: bool = False,
) -> list[CellEvalResult]:
    out: list[CellEvalResult] = []
    for rec in items:
        if only_5p and not rec["in_5p_subset"]:
            continue
        eres = rec["engines"].get(engine)
        if eres is None:
            continue
        matched = bool(eres["manual_matched"] if manual else eres["auto_matched"])
        reason = (
            str(eres.get("manual_note") or eres["auto_reason"])
            if manual and eres["manual_matched"] != eres["auto_matched"]
            else str(eres["auto_reason"])
        )
        out.append(
            CellEvalResult(
                check_id=str(rec["id"]),
                page=int(rec["page"]),
                category=str(rec["category"]),
                expected=str(rec["expected"]),
                matched=matched,
                extracted=str(eres["extracted"]),
                reason=reason,
            )
        )
    return out


def compute_replay_summary(
    manifest: dict[str, Any],
    audit: dict[str, Any],
) -> dict[str, Any]:
    """Recompute all per-engine, per-category, and pairwise cross-check metrics."""
    items = validate_audit_against_manifest(manifest, audit)

    engine_stats: dict[str, Any] = {}
    for eng, has_full in (
        ("docling", True),
        ("rapid_table", True),
        ("gmft", True),
        ("mineru_standard_5p", False),
    ):
        stat: dict[str, Any] = {}
        for subset_key, only_5p in (("full_80", False), ("subset_36", True)):
            if subset_key == "full_80" and not has_full:
                continue
            auto_res = _build_eval_results(items, eng, manual=False, only_5p=only_5p)
            man_res = _build_eval_results(items, eng, manual=True, only_5p=only_5p)
            by_cat: dict[str, dict[str, int]] = {}
            for cat in ("pinout", "abs_max", "electrical"):
                c_auto = [r for r in auto_res if r.category == cat]
                c_man = [r for r in man_res if r.category == cat]
                by_cat[cat] = {
                    "auto": sum(1 for r in c_auto if r.matched),
                    "manual": sum(1 for r in c_man if r.matched),
                    "total": len(c_man),
                }
            zh_ids = {rec["id"] for rec in items if rec["datasheet"] == "esp32c3_cn"}
            zh_auto = [r for r in auto_res if r.check_id in zh_ids]
            zh_man = [r for r in man_res if r.check_id in zh_ids]
            stat[subset_key] = {
                "auto_matched": sum(1 for r in auto_res if r.matched),
                "manual_matched": sum(1 for r in man_res if r.matched),
                "total": len(man_res),
                "by_category": by_cat,
                "esp32c3_cn": {
                    "auto": sum(1 for r in zh_auto if r.matched),
                    "manual": sum(1 for r in zh_man if r.matched),
                    "total": len(zh_man),
                },
            }
        engine_stats[eng] = stat

    def _pair_dict(summary: CrossCheckSummary) -> dict[str, Any]:
        return {
            "total": summary.total,
            "agree_correct": summary.agree_correct,
            "conflict": summary.conflict_one_right + summary.conflict_both_wrong_or_missing,
            "conflict_one_right": summary.conflict_one_right,
            "conflict_both_wrong_or_missing": summary.conflict_both_wrong_or_missing,
            "agree_wrong": summary.agree_wrong,
            "silent_wrong_ids": summary.silent_wrong_ids,
        }

    crosscheck: dict[str, Any] = {}
    for pair_name, primary_eng, secondary_eng, subsets in (
        (
            "docling+rapid_table",
            "docling",
            "rapid_table",
            (("full_80", False), ("subset_36", True)),
        ),
        ("docling+gmft", "docling", "gmft", (("full_80", False), ("subset_36", True))),
        ("docling+mineru_standard_5p", "docling", "mineru_standard_5p", (("subset_36", True),)),
    ):
        crosscheck[pair_name] = {}
        for subset_key, only_5p in subsets:
            crosscheck[pair_name][subset_key] = {
                "auto": _pair_dict(
                    evaluate_crosscheck(
                        _build_eval_results(items, primary_eng, manual=False, only_5p=only_5p),
                        _build_eval_results(items, secondary_eng, manual=False, only_5p=only_5p),
                    )
                ),
                "manual": _pair_dict(
                    evaluate_crosscheck(
                        _build_eval_results(items, primary_eng, manual=True, only_5p=only_5p),
                        _build_eval_results(items, secondary_eng, manual=True, only_5p=only_5p),
                    )
                ),
            }

    return {"engines": engine_stats, "crosscheck": crosscheck}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Replay per-engine accuracy and pairwise cross-check matrices from audit JSON."
    )
    parser.add_argument("--manifest", default="benchmarks/datasheets.json")
    parser.add_argument("--audit", default="benchmarks/audit_results.json")
    args = parser.parse_args(argv)

    manifest = json.loads(Path(args.manifest).read_text(encoding="utf-8"))
    audit = json.loads(Path(args.audit).read_text(encoding="utf-8"))
    summary = compute_replay_summary(manifest, audit)

    print("=== Engine Accuracy (auto / manual) ===")
    for eng, subsets in summary["engines"].items():
        for subset_key, s in subsets.items():
            pct_a = 100.0 * s["auto_matched"] / max(s["total"], 1)
            pct_m = 100.0 * s["manual_matched"] / max(s["total"], 1)
            print(
                f"  {eng:20s} {subset_key:9s}: "
                f"auto={s['auto_matched']}/{s['total']} ({pct_a:.1f}%)  "
                f"manual={s['manual_matched']}/{s['total']} ({pct_m:.1f}%)  "
                f"zh={s['esp32c3_cn']['auto']}/{s['esp32c3_cn']['manual']}/{s['esp32c3_cn']['total']}"
            )

    print("=== Pairwise Cross-Check (agree_correct / conflict / agree_wrong) ===")
    for pair_name, subsets in summary["crosscheck"].items():
        for subset_key, modes in subsets.items():
            for mode in ("auto", "manual"):
                m = modes[mode]
                print(
                    f"  {pair_name:28s} {subset_key:9s} [{mode:6s}]: "
                    f"agree_correct={m['agree_correct']}/{m['total']}  "
                    f"conflict={m['conflict']}/{m['total']}  "
                    f"agree_wrong={m['agree_wrong']}/{m['total']}"
                )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
