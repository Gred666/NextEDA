"""Table grid parsing and strict datasheet cell accuracy scoring.

Pure standard-library module used by benchmark scripts and unit-tested in CI.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from html.parser import HTMLParser
from typing import Any

_SPACE_RE = re.compile(r"\s+")
_UNICODE_REPLACEMENTS = (
    ("\u2013", "-"),  # en dash
    ("\u2014", "-"),  # em dash
    ("\u2212", "-"),  # minus sign
    ("\u03bc", "\u00b5"),  # Greek mu -> micro sign
    ("\u2126", "\u03a9"),  # ohm sign -> Greek Omega
    ("\u2103", "°C"),  # degree Celsius single char -> °C
    ("\u00a0", " "),  # nbsp
)


def normalize_cell(text: str) -> str:
    """Normalize harmless typography while preserving signs, decimals, and unit prefixes."""
    out = text
    for old, new in _UNICODE_REPLACEMENTS:
        out = out.replace(old, new)
    out = _SPACE_RE.sub(" ", out).strip()
    out = re.sub(r"-\s+(\d)", r"-\1", out)
    return out


class _HtmlTableParser(HTMLParser):
    """Expand HTML <table> tags with rowspan/colspan into dense 2D string grids."""

    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.tables: list[list[list[str]]] = []
        self._in_table = False
        self._rows: list[list[str]] = []
        self._spans: dict[tuple[int, int], str] = {}
        self._row_idx = -1
        self._col_idx = 0
        self._in_cell = False
        self._cell_buf: list[str] = []
        self._cell_rowspan = 1
        self._cell_colspan = 1

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        t = tag.lower()
        if t == "table":
            self._in_table = True
            self._rows = []
            self._spans = {}
            self._row_idx = -1
        elif t == "tr" and self._in_table:
            self._row_idx += 1
            self._col_idx = 0
            self._rows.append([])
        elif t in ("td", "th") and self._in_table:
            attr_map = {k.lower(): (v or "") for k, v in attrs}
            self._cell_rowspan = _safe_span(attr_map.get("rowspan", "1"))
            self._cell_colspan = _safe_span(attr_map.get("colspan", "1"))
            self._in_cell = True
            self._cell_buf = []
        elif t == "br" and self._in_cell:
            self._cell_buf.append(" ")

    def handle_data(self, data: str) -> None:
        if self._in_cell:
            self._cell_buf.append(data)

    def handle_endtag(self, tag: str) -> None:
        t = tag.lower()
        if t in ("td", "th") and self._in_cell:
            self._in_cell = False
            row = self._rows[self._row_idx]
            while (self._row_idx, self._col_idx) in self._spans:
                row.append(self._spans.pop((self._row_idx, self._col_idx)))
                self._col_idx += 1
            text = normalize_cell("".join(self._cell_buf))
            for dr in range(self._cell_rowspan):
                for dc in range(self._cell_colspan):
                    if dr == 0:
                        row.append(text)
                    else:
                        self._spans[(self._row_idx + dr, self._col_idx + dc)] = text
            self._col_idx += self._cell_colspan
        elif t == "tr" and self._in_table:
            row = self._rows[self._row_idx]
            while (self._row_idx, self._col_idx) in self._spans:
                row.append(self._spans.pop((self._row_idx, self._col_idx)))
                self._col_idx += 1
        elif t == "table" and self._in_table:
            self._in_table = False
            if self._rows:
                width = max(len(r) for r in self._rows)
                self.tables.append([r + [""] * (width - len(r)) for r in self._rows])


def _safe_span(raw: str) -> int:
    try:
        val = int(raw.strip())
    except ValueError:
        return 1
    return max(1, min(val, 64))


def parse_html_tables(html_text: str) -> list[list[list[str]]]:
    """Parse one or more HTML tables into dense 2D cell grids."""
    parser = _HtmlTableParser()
    parser.feed(html_text)
    parser.close()
    return parser.tables


@dataclass(slots=True)
class CellEvalResult:
    check_id: str
    page: int
    category: str
    expected: str
    matched: bool
    extracted: str
    reason: str


def _column_header_labels(grid: list[list[str]]) -> list[str]:
    """Combine top header rows (up to 3 rows) per column for multi-row TI/Sensirion headers."""
    if not grid:
        return []
    ncols = len(grid[0])
    header_rows = min(3, len(grid))
    labels: list[str] = []
    for c in range(ncols):
        parts: list[str] = []
        for r in range(header_rows):
            cell = normalize_cell(grid[r][c])
            if cell and cell not in parts:
                parts.append(cell)
        labels.append(" ".join(parts).lower())
    return labels


def _values_equal(extracted: str, expected: str) -> bool:
    ext = normalize_cell(extracted)
    exp = normalize_cell(expected)
    if ext == exp:
        return True
    # Allow compact spacing around operators/units without altering digits, signs, or prefixes.
    return ext.replace(" ", "") == exp.replace(" ", "")


def evaluate_checks(
    tables_by_page: dict[int, list[list[list[str]]]],
    checks: list[dict[str, Any]],
) -> list[CellEvalResult]:
    """Evaluate structured ground-truth table cell checks against extracted page tables."""
    results: list[CellEvalResult] = []
    for chk in checks:
        page = int(chk["page"])
        row_tokens = [normalize_cell(tok).lower() for tok in chk["row_match"]]
        col_aliases = [normalize_cell(a).lower() for a in chk["col_headers"]]
        expected = str(chk["expected"])
        page_tables = tables_by_page.get(page, [])

        best_extracted = ""
        matched = False
        reason = "no_table_on_page" if not page_tables else "row_not_found"

        for grid in page_tables:
            headers = _column_header_labels(grid)
            col_indices = (
                list(range(len(headers)))
                if col_aliases == ["*"]
                else [
                    idx
                    for idx, hdr in enumerate(headers)
                    if any(alias in hdr for alias in col_aliases)
                ]
            )
            for row in grid:
                row_joined = normalize_cell(" ".join(row)).lower()
                if not all(tok in row_joined for tok in row_tokens):
                    continue
                if not col_indices:
                    reason = "column_header_not_found"
                    continue
                for col_idx in col_indices:
                    cell_val = normalize_cell(row[col_idx]) if col_idx < len(row) else ""
                    if _values_equal(cell_val, expected):
                        matched = True
                        best_extracted = cell_val
                        reason = "exact_match"
                        break
                    if cell_val and not best_extracted:
                        best_extracted = cell_val
                        reason = "value_or_column_mismatch"
                if matched:
                    break
            if matched:
                break

        results.append(
            CellEvalResult(
                check_id=str(chk["id"]),
                page=page,
                category=str(chk["category"]),
                expected=expected,
                matched=matched,
                extracted=best_extracted,
                reason=reason,
            )
        )
    return results


@dataclass(slots=True)
class CrossCheckSummary:
    total: int
    agree_correct: int
    agree_wrong: int
    conflict_one_right: int
    conflict_both_wrong_or_missing: int
    silent_wrong_ids: list[str]


def evaluate_crosscheck(
    primary: list[CellEvalResult],
    secondary: list[CellEvalResult],
) -> CrossCheckSummary:
    """Compare two independent parsers' check results for D18 cross-verification safety.

    A check counts as ``agree_wrong`` (dangerous silent false positive) only when both
    parsers fail ground truth yet agree on the same non-empty normalized value.
    """
    sec_by_id = {r.check_id: r for r in secondary}
    agree_correct = 0
    agree_wrong = 0
    conflict_one_right = 0
    conflict_both_wrong_or_missing = 0
    silent_wrong_ids: list[str] = []

    for a in primary:
        b = sec_by_id.get(a.check_id)
        if b is None:
            conflict_both_wrong_or_missing += 1
            continue
        if a.matched and b.matched:
            agree_correct += 1
        elif a.matched != b.matched:
            conflict_one_right += 1
        else:
            a_val = normalize_cell(a.extracted)
            b_val = normalize_cell(b.extracted)
            if a_val and b_val and _values_equal(a_val, b_val):
                agree_wrong += 1
                silent_wrong_ids.append(a.check_id)
            else:
                conflict_both_wrong_or_missing += 1

    return CrossCheckSummary(
        total=len(primary),
        agree_correct=agree_correct,
        agree_wrong=agree_wrong,
        conflict_one_right=conflict_one_right,
        conflict_both_wrong_or_missing=conflict_both_wrong_or_missing,
        silent_wrong_ids=silent_wrong_ids,
    )
