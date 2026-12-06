"""Unit tests for the datasheet benchmark table scorer."""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from benchmarks.scoring import (
    CellEvalResult,
    evaluate_checks,
    evaluate_crosscheck,
    normalize_cell,
    parse_html_tables,
)


def test_parse_html_tables_expands_rowspan_and_colspan() -> None:
    html = """
    <table>
      <tr><th rowspan="2">Parameter</th><th colspan="2">Limits</th><th rowspan="2">Unit</th></tr>
      <tr><th>Min</th><th>Max</th></tr>
      <tr><td>VDD33</td><td>&minus;0.3</td><td>3.6</td><td>V</td></tr>
    </table>
    """
    grids = parse_html_tables(html)
    assert len(grids) == 1
    assert grids[0][0] == ["Parameter", "Limits", "Limits", "Unit"]
    assert grids[0][1] == ["Parameter", "Min", "Max", "Unit"]
    assert grids[0][2] == ["VDD33", "-0.3", "3.6", "V"]


def test_evaluate_checks_rejects_column_shift_and_unit_mismatch() -> None:
    grid = [
        ["PARAMETER", "MIN", "TYP", "MAX", "UNIT"],
        ["VENH", "", "1.6", "", "V"],
        ["VENL", "", "", "0.8", "V"],
        ["ILEAK", "", "0.01", "10", "mA"],
    ]
    checks = [
        {
            "id": "venh_min_shifted_to_typ",
            "page": 6,
            "category": "electrical",
            "row_match": ["VENH"],
            "col_headers": ["min"],
            "expected": "1.6",
        },
        {
            "id": "venl_max_exact",
            "page": 6,
            "category": "electrical",
            "row_match": ["VENL"],
            "col_headers": ["max"],
            "expected": "0.8",
        },
        {
            "id": "unit_prefix_mismatch",
            "page": 6,
            "category": "electrical",
            "row_match": ["ILEAK"],
            "col_headers": ["unit"],
            "expected": "nA",
        },
    ]
    res = {r.check_id: r for r in evaluate_checks({6: [grid]}, checks)}
    assert not res["venh_min_shifted_to_typ"].matched
    assert res["venl_max_exact"].matched
    assert not res["unit_prefix_mismatch"].matched


def test_normalize_cell_preserves_units_and_normalizes_typography() -> None:
    assert normalize_cell("\u221240 \u2103") == "-40 °C"
    assert normalize_cell("10 \u03bcA") == "10 µA"
    assert normalize_cell("45 k\u2126") == "45 kΩ"
    assert normalize_cell("10 mA") != normalize_cell("10 µA")


def test_evaluate_crosscheck_detects_silent_false_positive_and_conflicts() -> None:
    primary = [
        CellEvalResult("ok_both", 2, "abs_max", "15", True, "15", "exact_match"),
        CellEvalResult("silent_fp", 3, "electrical", "3", False, "37", "value_or_column_mismatch"),
        CellEvalResult("conflict_one", 6, "electrical", "1.6", True, "1.6", "exact_match"),
        CellEvalResult(
            "conflict_diff", 7, "electrical", "6.5", False, "1 mA", "value_or_column_mismatch"
        ),
    ]
    secondary = [
        CellEvalResult("ok_both", 2, "abs_max", "15", True, "15", "exact_match"),
        CellEvalResult("silent_fp", 3, "electrical", "3", False, "37", "value_or_column_mismatch"),
        CellEvalResult("conflict_one", 6, "electrical", "1.6", False, "", "row_not_found"),
        CellEvalResult(
            "conflict_diff", 7, "electrical", "6.5", False, "6.5 8.5", "value_or_column_mismatch"
        ),
    ]
    summary = evaluate_crosscheck(primary, secondary)
    assert summary.total == 4
    assert summary.agree_correct == 1
    assert summary.agree_wrong == 1
    assert summary.conflict_one_right == 1
    assert summary.conflict_both_wrong_or_missing == 1
    assert summary.silent_wrong_ids == ["silent_fp"]
