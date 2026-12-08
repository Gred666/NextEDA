"""Unit tests for the datasheet benchmark table scorer."""

from __future__ import annotations

import hashlib
import json
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from benchmarks.prepare_targets import verify_raw_pdf
from benchmarks.replay_crosscheck import compute_replay_summary
from benchmarks.run_benchmark import (
    _collect_docling_tables,
    _flush_results,
    _run_mineru,
    _run_paddle,
    resolve_provenance_page,
)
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


def test_evaluate_checks_uses_table_hint_never_expected_value() -> None:
    """Codex #25 blocker 1: wrong values in target table must not borrow 3.6 from sibling table."""
    check = {
        "id": "esp_abs_vdd_max",
        "page": 21,
        "category": "abs_max",
        "table_hint": "绝对最大",
        "row_match": ["VDD33"],
        "col_headers": ["最大值"],
        "expected": "3.6",
    }
    sibling_table = {
        "caption": "表 6-2. 建议工作条件",
        "grid": [
            ["符号", "参数", "最小值", "最大值", "单位"],
            ["VDD33", "电源管脚电压", "3.0", "3.6", "V"],
        ],
    }
    engine_a_tables = {
        21: [
            {
                "caption": "表 6-1. 绝对最大额定值",
                "grid": [
                    ["符号", "参数", "最小值", "最大值", "单位"],
                    ["VDD33", "电源管脚电压", "-0.3", "9.9", "V"],
                ],
            },
            sibling_table,
        ]
    }
    engine_b_tables = {
        21: [
            {
                "caption": "表 6-1. 绝对最大额定值",
                "grid": [
                    ["符号", "参数", "最小值", "最大值", "单位"],
                    ["VDD33", "电源管脚电压", "-0.3", "8.8", "V"],
                ],
            },
            sibling_table,
        ]
    }
    res_a = evaluate_checks(engine_a_tables, [check])
    res_b = evaluate_checks(engine_b_tables, [check])
    assert not res_a[0].matched
    assert res_a[0].extracted == "9.9"
    assert res_a[0].reason == "value_mismatch"
    assert not res_b[0].matched
    assert res_b[0].extracted == "8.8"
    assert res_b[0].reason == "value_mismatch"

    cc = evaluate_crosscheck(res_a, res_b)
    assert cc.agree_correct == 0
    assert cc.agree_wrong == 0
    assert cc.conflict_both_wrong_or_missing == 1


def test_evaluate_checks_reports_ambiguous_location_without_peeking_expected() -> None:
    """Multiple candidate rows/tables matching provenance must fail as ambiguous_location."""
    check = {
        "id": "dup_vdd",
        "page": 21,
        "category": "abs_max",
        "row_match": ["VDD33"],
        "col_headers": ["最大值"],
        "expected": "3.6",
    }
    tables = {
        21: [
            [
                ["符号", "最大值"],
                ["VDD33", "9.9"],
            ],
            [
                ["符号", "最大值"],
                ["VDD33", "3.6"],
            ],
        ]
    }
    res = evaluate_checks(tables, [check])
    assert not res[0].matched
    assert res[0].extracted == ""
    assert res[0].reason == "ambiguous_location"


def test_provenance_page_mapping_and_flush_rejects_missing_provenance(tmp_path: Path) -> None:
    """Codex #25 blocker 2: invalid provenance yields 0/1; valid local page maps to original."""
    assert resolve_provenance_page(None, [10, 11, 21]) == (None, "missing_page_provenance")
    assert resolve_provenance_page(0, [10, 11, 21]) == (None, "local_page_out_of_range:0")
    assert resolve_provenance_page(4, [10, 11, 21]) == (None, "local_page_out_of_range:4")
    assert resolve_provenance_page(3, [10, 11, 21]) == (21, None)

    def _make_docling_table(prov_list: list[object]) -> object:
        cells = [
            SimpleNamespace(
                text="符号",
                start_row_offset_idx=0,
                end_row_offset_idx=1,
                start_col_offset_idx=0,
                end_col_offset_idx=1,
                bbox=None,
            ),
            SimpleNamespace(
                text="最大值",
                start_row_offset_idx=0,
                end_row_offset_idx=1,
                start_col_offset_idx=1,
                end_col_offset_idx=2,
                bbox=None,
            ),
            SimpleNamespace(
                text="VDD33",
                start_row_offset_idx=1,
                end_row_offset_idx=2,
                start_col_offset_idx=0,
                end_col_offset_idx=1,
                bbox=None,
            ),
            SimpleNamespace(
                text="3.6",
                start_row_offset_idx=1,
                end_row_offset_idx=2,
                start_col_offset_idx=1,
                end_col_offset_idx=2,
                bbox=None,
            ),
        ]
        data = SimpleNamespace(num_rows=2, num_cols=2, table_cells=cells)
        return SimpleNamespace(data=data, prov=prov_list)

    manifest = {
        "datasheets": [
            {
                "id": "esp_test",
                "target_pages": [10, 11, 21],
                "checks": [
                    {
                        "id": "esp_abs_vdd_max",
                        "page": 21,
                        "category": "abs_max",
                        "row_match": ["VDD33"],
                        "col_headers": ["最大值"],
                        "expected": "3.6",
                    }
                ],
            }
        ]
    }

    # Case A: missing/out-of-range provenance must be dropped and yield 0/1 in _flush_results.
    bad_doc = SimpleNamespace(
        pages={},
        texts=[],
        tables=[
            _make_docling_table([]),
            _make_docling_table(
                [SimpleNamespace(page_no=99, bbox=SimpleNamespace(l=0, t=0, r=10, b=10))]
            ),
            _make_docling_table(
                [SimpleNamespace(page_no=3.0, bbox=SimpleNamespace(l=0, t=0, r=10, b=10))]
            ),
        ],
    )
    tbp_bad, prov_bad, dropped_bad, _ = _collect_docling_tables(bad_doc, [10, 11, 21])
    assert tbp_bad == {}
    assert prov_bad == []
    assert [table["reason"] for table in dropped_bad] == [
        "missing_page_provenance",
        "local_page_out_of_range:99",
        "invalid_page_provenance",
    ]
    payload_bad = _flush_results(
        "docling_bad",
        8,
        0.1,
        manifest,
        {
            "esp_test": {
                "has_page_no": False,
                "prov_samples": [],
                "dropped_tables": dropped_bad,
                "tables_by_page": {"21": [[["符号", "最大值"], ["VDD33", "3.6"]]]},
            }
        },
        tmp_path,
    )
    assert payload_bad["total_matched"] == 0
    assert payload_bad["total_checks"] == 1
    assert payload_bad["evaluation"]["esp_test"]["details"][0]["reason"].startswith(
        "unverified_page_provenance"
    )

    # Case B: valid local page 3 maps back to original page 21 and yields 1/1 exact_match.
    good_bbox = SimpleNamespace(l=10.0, t=100.0, r=200.0, b=200.0)
    good_doc = SimpleNamespace(
        pages={},
        texts=[],
        tables=[_make_docling_table([SimpleNamespace(page_no=3, bbox=good_bbox)])],
    )
    tbp_good, prov_good, dropped_good, _ = _collect_docling_tables(good_doc, [10, 11, 21])
    assert 21 in tbp_good
    assert dropped_good == []
    payload_good = _flush_results(
        "docling_good",
        8,
        0.1,
        manifest,
        {
            "esp_test": {
                "has_page_no": bool(prov_good),
                "prov_samples": prov_good,
                "dropped_tables": dropped_good,
                "tables_by_page": {str(k): v for k, v in tbp_good.items()},
            }
        },
        tmp_path,
    )
    assert payload_good["total_matched"] == 1
    assert payload_good["evaluation"]["esp_test"]["details"][0]["reason"] == "exact_match"


@pytest.mark.parametrize("engine", ["paddleocr_vl", "ppstructure_v3", "mineru"])
@pytest.mark.parametrize(
    ("page_metadata", "matched_page", "drop_reason"),
    [
        ({}, None, "missing_page_provenance"),
        ({"page": None}, None, "missing_page_provenance"),
        ({"page": "1"}, None, "invalid_page_provenance"),
        ({"page": True}, None, "invalid_page_provenance"),
        ({"page": -1}, None, "local_page_out_of_range:0"),
        ({"page": 2}, None, "local_page_out_of_range:3"),
        ({"page": 0}, 21, None),
        ({"page": 1}, 23, None),
    ],
)
def test_engine_results_use_reported_pdf_page(
    engine: str,
    page_metadata: dict[str, object],
    matched_page: int | None,
    drop_reason: str | None,
    monkeypatch: pytest.MonkeyPatch,
    tmp_path: Path,
) -> None:
    # Only one parsed page is emitted. Its output position tells us nothing about its PDF page.
    manifest = {
        "datasheets": [
            {
                "id": "sample",
                "target_pages": [21, 23],
                "checks": [
                    {
                        "id": f"limit_{page}",
                        "page": page,
                        "category": "abs_max",
                        "row_match": ["VDD"],
                        "col_headers": ["Max"],
                        "expected": "3.6",
                    }
                    for page in (21, 23)
                ],
            }
        ]
    }
    html = "<table><tr><th>Parameter</th><th>Max</th></tr><tr><td>VDD</td><td>3.6</td></tr></table>"
    bbox = [0, 0, 100, 100]
    if engine == "mineru":
        page = {"blocks": [{"type": "table", "html": html, "bbox": bbox}]}
        if "page" in page_metadata:
            page["page_idx"] = page_metadata["page"]
        result = SimpleNamespace(to_dict=lambda: {"pages": [page]})
        parser = SimpleNamespace(parse=lambda _path: result)
        monkeypatch.setenv("MINERU_DEVICE_MODE", "cpu")
        monkeypatch.setitem(sys.modules, "torch", SimpleNamespace(set_num_threads=lambda _n: None))
        monkeypatch.setitem(
            sys.modules, "mineru.parser", SimpleNamespace(MinerUParser=lambda **_kwargs: parser)
        )
        _run_mineru(manifest, tmp_path, tmp_path, engine, threads=1)
    else:
        page = {"parsing_res_list": [{"block_label": "table", "block_content": html, "bbox": bbox}]}
        if "page" in page_metadata:
            page["page_index"] = page_metadata["page"]
        pipeline = SimpleNamespace(predict=lambda _path: [SimpleNamespace(json={"res": page})])
        monkeypatch.setitem(
            sys.modules,
            "paddleocr",
            SimpleNamespace(
                PaddleOCRVL=lambda **_kwargs: pipeline,
                PPStructureV3=lambda **_kwargs: pipeline,
            ),
        )
        _run_paddle(manifest, tmp_path, tmp_path, threads=1, mode=engine)

    payload = json.loads((tmp_path / f"{engine}_result.json").read_text(encoding="utf-8"))
    doc = payload["docs"]["sample"]
    details = payload["evaluation"]["sample"]["details"]
    actual_pages = [check["page"] for check in details if check["matched"]]
    assert payload["total_checks"] == 2
    if matched_page is None:
        assert actual_pages == []
        assert not doc["tables_by_page"]
        assert len(doc["dropped_tables"]) == 1
        assert doc["dropped_tables"][0]["reason"] == drop_reason
        assert {check["reason"] for check in details} == {
            f"unverified_page_provenance:{drop_reason}"
        }
    else:
        assert actual_pages == [matched_page]
        assert list(doc["tables_by_page"]) == [str(matched_page)]
        assert [sample["page"] for sample in doc["prov_samples"]] == [matched_page]
        assert not doc["dropped_tables"]


def test_verify_raw_pdf_checks_size_and_sha256(tmp_path: Path) -> None:
    sample = tmp_path / "sample.pdf"
    content = b"%PDF-1.4\nfake-datasheet\n"
    sample.write_bytes(content)
    digest = hashlib.sha256(content).hexdigest()

    verify_raw_pdf(sample, len(content), digest)
    with pytest.raises(ValueError, match="Byte size mismatch"):
        verify_raw_pdf(sample, len(content) + 1, digest)
    with pytest.raises(ValueError, match="SHA-256 mismatch"):
        verify_raw_pdf(sample, len(content), "0" * 64)


def test_committed_audit_results_replay_matches_manifest_and_zero_silent_wrong() -> None:
    bench_dir = Path(__file__).resolve().parents[1] / "benchmarks"
    manifest = json.loads((bench_dir / "datasheets.json").read_text(encoding="utf-8"))
    audit = json.loads((bench_dir / "audit_results.json").read_text(encoding="utf-8"))
    summary = compute_replay_summary(manifest, audit)

    assert summary["engines"]["docling"]["full_80"]["auto_matched"] == 74
    assert summary["engines"]["docling"]["full_80"]["manual_matched"] == 75
    assert summary["engines"]["rapid_table"]["full_80"]["auto_matched"] == 58
    assert summary["engines"]["rapid_table"]["full_80"]["manual_matched"] == 61
    assert summary["engines"]["gmft"]["full_80"]["auto_matched"] == 66
    assert summary["engines"]["gmft"]["full_80"]["manual_matched"] == 68
    assert summary["engines"]["mineru_standard_5p"]["subset_36"]["manual_matched"] == 33

    for pair_name, subsets in summary["crosscheck"].items():
        for subset_key, modes in subsets.items():
            assert modes["manual"]["agree_wrong"] == 0, (
                f"{pair_name}/{subset_key} manual agree_wrong != 0"
            )
            assert modes["manual"]["silent_wrong_ids"] == []
