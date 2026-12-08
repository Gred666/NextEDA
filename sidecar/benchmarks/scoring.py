"""Table grid parsing and strict datasheet cell accuracy scoring.

Pure standard-library module used by benchmark scripts and unit-tested in CI.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from html.parser import HTMLParser
from typing import Any

_SPACE_RE = re.compile(r"\s+")
_ASCII_ALNUM_RE = re.compile(r"[a-z0-9]")
_NUMERIC_CELL_RE = re.compile(r"^[+-]?\d+(?:[.,]\d+)?(?:\s*%|\s*°c)?$")
_SUBHEADER_TOKENS = (
    "parameter",
    "min",
    "typ",
    "max",
    "unit",
    "units",
    "name",
    "no.",
    "thermal metric",
    "test condition",
)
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


def _unpack_table(entry: Any) -> tuple[str, list[list[str]]]:
    """Accept either a plain 2D grid or a provenance dict {'caption': ..., 'grid': ...}."""
    if isinstance(entry, dict):
        caption = str(entry.get("caption") or "")
        grid = entry.get("grid") or []
        return caption, grid
    return "", entry


def _is_header_continuation(prev_row: list[str], curr_row: list[str], row_idx: int) -> bool:
    """Return True when ``curr_row`` is structurally part of a multi-row table header."""
    prev_norm = [normalize_cell(c).lower() for c in prev_row]
    curr_norm = [normalize_cell(c).lower() for c in curr_row]
    if not any(curr_norm):
        return False
    # Never swallow a row containing standalone numeric measurements as a header row.
    if any(_NUMERIC_CELL_RE.match(c) for c in curr_norm if c):
        return False

    # Vertical rowspan repetition (e.g. "TYPE (1)" or "THERMAL METRIC (1)").
    shared_non_empty = sum(1 for a, b in zip(prev_norm, curr_norm, strict=False) if a and a == b)
    if shared_non_empty > 0:
        return True

    curr_joined = " ".join(curr_norm)
    # Explicit subheader row underneath a spanning banner or group header (e.g. PIN -> NAME | NO.).
    if row_idx == 1 and any(tok in curr_joined for tok in _SUBHEADER_TOKENS):
        return True

    # Blank leading column continuation for multi-row TI thermal package headers (e.g. "2 PINS").
    prev_lead = prev_norm[0] if prev_norm else ""
    curr_lead = curr_norm[0] if curr_norm else ""
    return not curr_lead and (not prev_lead or "thermal metric" in prev_lead)


def _table_headers_and_body_start(grid: list[list[str]]) -> tuple[list[str], int]:
    """Determine header row span without swallowing normal parameter data rows."""
    if not grid:
        return [], 0
    ncols = len(grid[0])
    header_end = 1

    for r in range(1, min(3, len(grid))):
        if _is_header_continuation(grid[r - 1], grid[r], r):
            header_end = r + 1
        else:
            break

    labels: list[str] = []
    for c in range(ncols):
        parts: list[str] = []
        for r in range(header_end):
            cell = normalize_cell(grid[r][c]) if c < len(grid[r]) else ""
            if cell and cell not in parts:
                parts.append(cell)
        labels.append(" ".join(parts).lower())
    return labels, header_end


def _header_matches_alias(hdr: str, alias: str) -> bool:
    """Match column aliases with ASCII token boundaries to prevent false substrings."""
    if not alias or not hdr:
        return False
    if _ASCII_ALNUM_RE.search(alias):
        return bool(re.search(rf"(?<![a-z0-9]){re.escape(alias)}(?![a-z0-9])", hdr))
    return alias in hdr


def _table_matches_hint(caption: str, grid: list[list[str]], hint: str) -> bool:
    if not hint:
        return True
    if hint in normalize_cell(caption).lower():
        return True
    top_text = normalize_cell(" ".join(" ".join(r) for r in grid[:2])).lower()
    return hint in top_text


def _values_equal(extracted: str, expected: str) -> bool:
    ext = normalize_cell(extracted)
    exp = normalize_cell(expected)
    if ext == exp:
        return True
    # Allow compact spacing around operators/units without altering digits, signs, or prefixes.
    return ext.replace(" ", "") == exp.replace(" ", "")


def evaluate_checks(
    tables_by_page: dict[int, list[Any]],
    checks: list[dict[str, Any]],
) -> list[CellEvalResult]:
    """Locate each target cell strictly by provenance, then compare against ground truth.

    Candidate selection uses only page, optional ``table_hint``, ``row_match``, and
    ``col_headers`` — never ``expected``. Multiple matching cells are reported as
    ``ambiguous_location`` (unverifiable) rather than picking a matching value.
    """
    results: list[CellEvalResult] = []
    for chk in checks:
        page = int(chk["page"])
        hint = normalize_cell(str(chk.get("table_hint") or "")).lower()
        row_tokens = [normalize_cell(tok).lower() for tok in chk["row_match"]]
        col_aliases = [normalize_cell(a).lower() for a in chk["col_headers"]]
        expected = str(chk["expected"])
        raw_page_tables = tables_by_page.get(page, [])

        if not raw_page_tables:
            results.append(
                CellEvalResult(
                    check_id=str(chk["id"]),
                    page=page,
                    category=str(chk["category"]),
                    expected=expected,
                    matched=False,
                    extracted="",
                    reason="no_table_on_page",
                )
            )
            continue

        candidate_tables: list[list[list[str]]] = []
        for entry in raw_page_tables:
            caption, grid = _unpack_table(entry)
            if not grid:
                continue
            if _table_matches_hint(caption, grid, hint):
                candidate_tables.append(grid)

        if not candidate_tables:
            results.append(
                CellEvalResult(
                    check_id=str(chk["id"]),
                    page=page,
                    category=str(chk["category"]),
                    expected=expected,
                    matched=False,
                    extracted="",
                    reason="table_hint_not_found" if hint else "no_table_on_page",
                )
            )
            continue

        candidates: list[tuple[int, int, int, str]] = []
        saw_row_without_col = False

        for t_idx, grid in enumerate(candidate_tables):
            headers, body_start = _table_headers_and_body_start(grid)
            col_indices = [
                idx
                for idx, hdr in enumerate(headers)
                if any(_header_matches_alias(hdr, alias) for alias in col_aliases)
            ]
            for r_idx in range(body_start, len(grid)):
                row = grid[r_idx]
                row_joined = normalize_cell(" ".join(row)).lower()
                if not all(tok in row_joined for tok in row_tokens):
                    continue
                if not col_indices:
                    saw_row_without_col = True
                    continue
                for col_idx in col_indices:
                    cell_val = normalize_cell(row[col_idx]) if col_idx < len(row) else ""
                    candidates.append((t_idx, r_idx, col_idx, cell_val))

        if not candidates:
            reason = "column_header_not_found" if saw_row_without_col else "row_not_found"
            matched = False
            extracted = ""
        elif len(candidates) > 1:
            reason = "ambiguous_location"
            matched = False
            extracted = ""
        else:
            extracted = candidates[0][3]
            if _values_equal(extracted, expected):
                matched = True
                reason = "exact_match"
            else:
                matched = False
                reason = "value_mismatch" if extracted else "empty_cell"

        results.append(
            CellEvalResult(
                check_id=str(chk["id"]),
                page=page,
                category=str(chk["category"]),
                expected=expected,
                matched=matched,
                extracted=extracted,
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
