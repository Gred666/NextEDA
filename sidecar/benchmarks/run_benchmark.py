"""CPU benchmark harness for datasheet PDF parsers (Docling, PaddleOCR, MinerU, gmft, RapidTable).

Designed to run inside an engine-specific isolated Python 3.12 virtual environment
while keeping heavy ML imports lazy so the core sidecar CI stays lightweight.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import mimetypes
import os
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

from benchmarks.scoring import CellEvalResult, evaluate_checks, normalize_cell, parse_html_tables


def _configure_cpu_env(threads: int) -> None:
    os.environ["CUDA_VISIBLE_DEVICES"] = ""
    for key in ("OMP_NUM_THREADS", "MKL_NUM_THREADS", "OPENBLAS_NUM_THREADS", "CPU_NUM_THREADS"):
        os.environ[key] = str(threads)
    # Prevent openpyxl/paddlex from hitting Windows registry inside AppContainer sandboxes.
    mimetypes._mimetypes_read_windows_registry = None  # type: ignore[attr-defined]
    mimetypes.init(files=[])


def resolve_provenance_page(
    local_page: object,
    target_pages: list[int],
    *,
    zero_based: bool = False,
) -> tuple[int | None, str | None]:
    """Map an explicit local PDF page to its original datasheet page."""
    if local_page is None:
        return None, "missing_page_provenance"
    if type(local_page) is not int:
        return None, "invalid_page_provenance"
    local_page_1based = local_page + 1 if zero_based else local_page
    if not (1 <= local_page_1based <= len(target_pages)):
        return None, f"local_page_out_of_range:{local_page_1based}"
    return target_pages[local_page_1based - 1], None


def _docling_table_to_grid(table: Any) -> tuple[list[list[str]], bool]:
    data = table.data
    nrows, ncols = data.num_rows, data.num_cols
    grid = [["" for _ in range(ncols)] for _ in range(nrows)]
    has_cell_bbox = False
    for cell in data.table_cells:
        if getattr(cell, "bbox", None) is not None:
            has_cell_bbox = True
        text = (cell.text or "").strip()
        for r in range(cell.start_row_offset_idx, min(cell.end_row_offset_idx, nrows)):
            for c in range(cell.start_col_offset_idx, min(cell.end_col_offset_idx, ncols)):
                grid[r][c] = text
    return grid, has_cell_bbox


def _bbox_to_top_left(bbox: Any, page_height: float) -> tuple[float, float, float, float]:
    """Normalize a Docling BoundingBox to top-left origin (l, t, r, b) in points."""
    to_tl = getattr(bbox, "to_top_left_origin", None)
    if callable(to_tl) and page_height > 0:
        tl = to_tl(page_height)
        return float(tl.l), float(tl.t), float(tl.r), float(tl.b)
    return float(bbox.l), float(bbox.t), float(bbox.r), float(bbox.b)


def _collect_docling_tables(
    document: Any,
    target_pages: list[int],
) -> tuple[dict[int, list[dict[str, Any]]], list[dict[str, Any]], list[dict[str, Any]], bool]:
    """Collect Docling tables with strict page provenance and heading captions."""
    pages_meta = getattr(document, "pages", None) or {}
    text_items_by_local_page: dict[int, list[tuple[float, float, str]]] = {}
    for item in getattr(document, "texts", None) or []:
        prov = getattr(item, "prov", None) or []
        if not prov:
            continue
        local_p = getattr(prov[0], "page_no", None)
        orig_p, _ = resolve_provenance_page(local_p, target_pages)
        if orig_p is None:
            continue
        page_obj = pages_meta.get(local_p)
        page_h = float(page_obj.size.height) if page_obj and getattr(page_obj, "size", None) else 0
        _, top, _, bottom = _bbox_to_top_left(prov[0].bbox, page_h)
        txt = normalize_cell(str(getattr(item, "text", "") or ""))
        if not txt:
            continue
        label = str(getattr(item, "label", "") or "").lower()
        if any(k in label for k in ("header", "title", "caption")) or len(txt) <= 80:
            text_items_by_local_page.setdefault(local_p, []).append((top, bottom, txt))

    raw_tables_by_local_page: dict[int, list[tuple[float, float, list[float], Any, bool]]] = {}
    dropped_tables: list[dict[str, Any]] = []
    has_cell_bbox = False

    for tbl in getattr(document, "tables", None) or []:
        grid, cell_bbox = _docling_table_to_grid(tbl)
        has_cell_bbox = has_cell_bbox or cell_bbox
        prov = getattr(tbl, "prov", None) or []
        if not prov:
            dropped_tables.append({"reason": "missing_page_provenance"})
            continue
        local_p = getattr(prov[0], "page_no", None)
        orig_p, err = resolve_provenance_page(local_p, target_pages)
        if orig_p is None:
            dropped: dict[str, str | int] = {"reason": err or "invalid_page_provenance"}
            if type(local_p) is int:
                dropped["local_p"] = local_p
            dropped_tables.append(dropped)
            continue
        bbox = prov[0].bbox
        page_obj = pages_meta.get(local_p)
        page_h = float(page_obj.size.height) if page_obj and getattr(page_obj, "size", None) else 0
        l_pt, t_pt, r_pt, b_pt = _bbox_to_top_left(bbox, page_h)
        bbox_list = [round(bbox.l, 1), round(bbox.t, 1), round(bbox.r, 1), round(bbox.b, 1)]
        raw_tables_by_local_page.setdefault(local_p, []).append(
            (t_pt, b_pt, bbox_list, grid, cell_bbox)
        )

    tables_by_page: dict[int, list[dict[str, Any]]] = {}
    prov_samples: list[dict[str, Any]] = []
    for local_p, items in sorted(raw_tables_by_local_page.items()):
        orig_p = target_pages[local_p - 1]
        items.sort(key=lambda x: x[0])
        headings = sorted(text_items_by_local_page.get(local_p, []), key=lambda x: x[0])
        prev_bottom = -1.0
        for top_y, bottom_y, bbox_list, grid, cell_bbox in items:
            caption_parts = [
                txt for t_y, _, txt in headings if (prev_bottom - 2.0) <= t_y <= (top_y + 4.0)
            ]
            caption = " ".join(caption_parts)
            tables_by_page.setdefault(orig_p, []).append(
                {"caption": caption, "bbox": bbox_list, "grid": grid}
            )
            prov_samples.append({"page": orig_p, "bbox": bbox_list, "cell_bbox": cell_bbox})
            prev_bottom = max(prev_bottom, bottom_y)

    return tables_by_page, prov_samples, dropped_tables, has_cell_bbox


def _run_docling(
    manifest: dict[str, Any],
    pdf_dir: Path,
    threads: int,
    do_ocr: bool,
) -> dict[str, Any]:
    import torch
    from docling.datamodel.accelerator_options import AcceleratorDevice, AcceleratorOptions
    from docling.datamodel.base_models import InputFormat
    from docling.datamodel.pipeline_options import PdfPipelineOptions, TableFormerMode
    from docling.document_converter import DocumentConverter, PdfFormatOption

    torch.set_num_threads(threads)
    t0 = time.perf_counter()
    opts = PdfPipelineOptions()
    opts.do_ocr = do_ocr
    opts.do_table_structure = True
    opts.table_structure_options.mode = TableFormerMode.ACCURATE
    opts.accelerator_options = AcceleratorOptions(num_threads=threads, device=AcceleratorDevice.CPU)
    converter = DocumentConverter(
        format_options={InputFormat.PDF: PdfFormatOption(pipeline_options=opts)}
    )
    converter.initialize_pipeline(InputFormat.PDF)
    init_sec = time.perf_counter() - t0

    docs_out: dict[str, Any] = {}
    for ds in manifest["datasheets"]:
        pdf_path = pdf_dir / f"{ds['id']}_target.pdf"
        target_pages: list[int] = ds["target_pages"]
        ts = time.perf_counter()
        result = converter.convert(str(pdf_path))
        elapsed = time.perf_counter() - ts

        tables_by_page, prov_samples, dropped_tables, has_cell_bbox = _collect_docling_tables(
            result.document, target_pages
        )

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "dropped_tables": dropped_tables,
            "has_page_no": bool(prov_samples),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": has_cell_bbox,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
        print(
            f"  [docling] {ds['id']}: {elapsed:.2f}s ({elapsed / len(target_pages):.2f}s/p) "
            f"tables={docs_out[ds['id']]['table_count']} dropped={len(dropped_tables)}",
            flush=True,
        )
    return {"init_sec": round(init_sec, 3), "docs": docs_out}


def _walk_mineru_tables(
    node: Any,
    page_idx: object,
    out: list[tuple[object, str, Any, str]],
    last_heading: list[str],
) -> None:
    if isinstance(node, dict):
        cur_page = node.get("page_idx", page_idx)
        btype = str(node.get("type") or "").lower()
        if btype in ("title", "table_caption", "heading"):
            txt = normalize_cell(str(node.get("text") or node.get("content") or ""))
            if txt:
                last_heading[0] = txt
        html_cand = (
            node.get("html")
            or node.get("table_body")
            or (node.get("content") if isinstance(node.get("content"), str) else "")
        )
        if (btype == "table" or "<table" in str(html_cand).lower()) and "<table" in str(
            html_cand
        ).lower():
            caption = normalize_cell(
                str(node.get("table_caption") or node.get("caption") or last_heading[0])
            )
            out.append((cur_page, str(html_cand), node.get("bbox"), caption))
            return
        for val in node.values():
            _walk_mineru_tables(val, cur_page, out, last_heading)
    elif isinstance(node, list):
        for item in node:
            _walk_mineru_tables(item, page_idx, out, last_heading)


def _flush_results(
    engine: str,
    threads: int,
    init_sec: float,
    manifest: dict[str, Any],
    docs_out: dict[str, Any],
    out_dir: Path,
) -> dict[str, Any]:
    eval_summary: dict[str, Any] = {}
    total_ok = 0
    total_all = 0
    for ds in manifest["datasheets"]:
        ds_id = ds["id"]
        if ds_id not in docs_out:
            continue
        doc_rec = docs_out[ds_id]
        allowed_pages = {int(p) for p in ds["target_pages"]}
        dropped_tables = doc_rec.get("dropped_tables") or []
        has_provenance = bool(doc_rec.get("has_page_no")) and bool(doc_rec.get("prov_samples"))

        if not has_provenance:
            drop_suffix = (
                f":{dropped_tables[0]['reason']}"
                if dropped_tables and isinstance(dropped_tables[0], dict)
                else ""
            )
            checks = [
                CellEvalResult(
                    check_id=str(chk["id"]),
                    page=int(chk["page"]),
                    category=str(chk["category"]),
                    expected=str(chk["expected"]),
                    matched=False,
                    extracted="",
                    reason=f"unverified_page_provenance{drop_suffix}",
                )
                for chk in ds["checks"]
            ]
        else:
            tbp = {
                int(k): v for k, v in doc_rec["tables_by_page"].items() if int(k) in allowed_pages
            }
            checks = evaluate_checks(tbp, ds["checks"])
            if dropped_tables:
                drop_reason = (
                    dropped_tables[0].get("reason", "dropped")
                    if isinstance(dropped_tables[0], dict)
                    else "dropped"
                )
                for c in checks:
                    if not c.matched and c.reason == "no_table_on_page":
                        c.reason = f"unverified_page_provenance:{drop_reason}"

        ok = sum(1 for c in checks if c.matched)
        total_ok += ok
        total_all += len(checks)
        eval_summary[ds_id] = {
            "matched": ok,
            "total": len(checks),
            "details": [
                {
                    "id": c.check_id,
                    "page": c.page,
                    "category": c.category,
                    "expected": c.expected,
                    "extracted": c.extracted,
                    "matched": c.matched,
                    "reason": c.reason,
                }
                for c in checks
            ],
        }

    payload = {
        "engine": engine,
        "threads": threads,
        "init_sec": round(init_sec, 3),
        "total_matched": total_ok,
        "total_checks": total_all,
        "accuracy_pct": round(100.0 * total_ok / max(total_all, 1), 1),
        "docs": docs_out,
        "evaluation": eval_summary,
    }
    out_file = out_dir / f"{engine}_result.json"
    out_file.parent.mkdir(parents=True, exist_ok=True)
    out_file.write_text(json.dumps(payload, ensure_ascii=False, indent=2), encoding="utf-8")
    return payload


def _run_mineru(
    manifest: dict[str, Any],
    pdf_dir: Path,
    out_dir: Path,
    engine_name: str,
    threads: int,
    tier: str = "flash",
) -> dict[str, Any]:
    import torch
    from mineru.parser import MinerUParser

    torch.set_num_threads(threads)
    os.environ["MINERU_DEVICE_MODE"] = "cpu"
    t0 = time.perf_counter()
    parser = MinerUParser(tier=tier, parse_mode="auto", image_analysis=False)
    init_sec = time.perf_counter() - t0

    docs_out: dict[str, Any] = {}
    for ds in manifest["datasheets"]:
        pdf_path = pdf_dir / f"{ds['id']}_target.pdf"
        target_pages: list[int] = ds["target_pages"]
        ts = time.perf_counter()
        result = parser.parse(pdf_path)
        elapsed = time.perf_counter() - ts

        raw_dict = result.to_dict()
        found: list[tuple[object, str, Any, str]] = []
        pages_list = raw_dict.get("pages") or raw_dict.get("pdf_info") or []
        if isinstance(pages_list, list) and pages_list:
            for page in pages_list:
                _walk_mineru_tables(page, None, found, [""])
        else:
            _walk_mineru_tables(raw_dict, None, found, [""])

        tables_by_page: dict[int, list[dict[str, Any]]] = {}
        prov_samples: list[dict[str, Any]] = []
        dropped_tables: list[dict[str, Any]] = []
        for local_idx, html_body, bbox, caption in found:
            orig_p, err = resolve_provenance_page(local_idx, target_pages, zero_based=True)
            if orig_p is None:
                dropped_tables.append({"reason": err or "invalid_page_provenance"})
                continue
            for g in parse_html_tables(html_body):
                tables_by_page.setdefault(orig_p, []).append(
                    {"caption": caption, "bbox": bbox, "grid": g}
                )
            if bbox is not None:
                prov_samples.append({"page": orig_p, "bbox": bbox})

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "dropped_tables": dropped_tables,
            "has_page_no": bool(tables_by_page),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": False,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
        _flush_results(engine_name, threads, init_sec, manifest, docs_out, out_dir)
        print(
            f"  [{engine_name}] {ds['id']}: {elapsed:.2f}s ({elapsed / len(target_pages):.2f}s/p) "
            f"tables={docs_out[ds['id']]['table_count']} dropped={len(dropped_tables)}",
            flush=True,
        )
    return {"init_sec": round(init_sec, 3), "docs": docs_out}


def _extract_paddle_tables(
    page_dict: dict[str, Any],
) -> tuple[list[dict[str, Any]], list[Any], bool]:
    entries: list[dict[str, Any]] = []
    bboxes: list[Any] = []
    has_cell_bbox = False
    last_title = ""
    for key in ("parsing_res_list", "table_res_list", "boxes"):
        blocks = page_dict.get(key) or []
        for blk in blocks:
            if not isinstance(blk, dict):
                continue
            label = str(blk.get("block_label") or blk.get("label") or "").lower()
            content = str(blk.get("block_content") or "")
            if any(k in label for k in ("title", "caption", "header")) and content:
                last_title = normalize_cell(content)
            html = blk.get("block_content") or blk.get("pred_html") or blk.get("html") or ""
            if blk.get("cell_box_list") or blk.get("cell_box"):
                has_cell_bbox = True
            if label == "table" or "<table" in str(html).lower():
                bbox = blk.get("block_bbox") or blk.get("coordinate") or blk.get("bbox")
                for grid in parse_html_tables(str(html)):
                    entries.append({"caption": last_title, "bbox": bbox, "grid": grid})
                if bbox is not None:
                    bboxes.append(bbox)
    return entries, bboxes, has_cell_bbox


def _run_paddle(
    manifest: dict[str, Any],
    pdf_dir: Path,
    out_dir: Path,
    threads: int,
    mode: str,
) -> dict[str, Any]:
    from paddleocr import PaddleOCRVL, PPStructureV3

    t0 = time.perf_counter()
    if mode == "paddleocr_vl":
        pipeline = PaddleOCRVL(
            device="cpu",
            cpu_threads=threads,
            use_doc_orientation_classify=False,
            use_doc_unwarping=False,
        )
    else:
        pipeline = PPStructureV3(
            device="cpu",
            cpu_threads=threads,
            enable_mkldnn=False,
            use_doc_orientation_classify=False,
            use_doc_unwarping=False,
            use_formula_recognition=False,
            use_chart_recognition=False,
            use_seal_recognition=False,
        )
    init_sec = time.perf_counter() - t0

    docs_out: dict[str, Any] = {}
    for ds in manifest["datasheets"]:
        pdf_path = pdf_dir / f"{ds['id']}_target.pdf"
        target_pages: list[int] = ds["target_pages"]
        ts = time.perf_counter()
        results = list(pipeline.predict(str(pdf_path)))
        elapsed = time.perf_counter() - ts

        tables_by_page: dict[int, list[dict[str, Any]]] = {}
        prov_samples: list[dict[str, Any]] = []
        dropped_tables: list[dict[str, Any]] = []
        has_cell_bbox = False
        for res in results:
            page_dict = getattr(res, "json", None)
            if callable(page_dict):
                page_dict = page_dict()
            if isinstance(page_dict, dict) and "res" in page_dict:
                page_dict = page_dict["res"]
            if not isinstance(page_dict, dict):
                continue
            orig_p, err = resolve_provenance_page(
                page_dict.get("page_index"), target_pages, zero_based=True
            )
            if orig_p is None:
                dropped_tables.append({"reason": err or "invalid_page_provenance"})
                continue
            entries, bboxes, cell_bbox = _extract_paddle_tables(page_dict)
            has_cell_bbox = has_cell_bbox or cell_bbox
            for e in entries:
                tables_by_page.setdefault(orig_p, []).append(e)
            for b in bboxes:
                prov_samples.append({"page": orig_p, "bbox": b})

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "dropped_tables": dropped_tables,
            "has_page_no": bool(prov_samples),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": has_cell_bbox,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
        _flush_results(mode, threads, init_sec, manifest, docs_out, out_dir)
        print(
            f"  [{mode}] {ds['id']}: {elapsed:.2f}s ({elapsed / len(target_pages):.2f}s/p) "
            f"tables={docs_out[ds['id']]['table_count']} dropped={len(dropped_tables)}",
            flush=True,
        )
    return {"init_sec": round(init_sec, 3), "docs": docs_out}


def _gmft_df_to_grid(df: Any) -> list[list[str]]:
    import pandas as pd

    def _clean(val: Any) -> str:
        if val is None:
            return ""
        try:
            if bool(pd.isna(val)):
                return ""
        except (TypeError, ValueError):
            pass
        return str(val).replace("\n", " ").strip()

    rows: list[list[str]] = []
    cols = df.columns
    if isinstance(cols, pd.MultiIndex):
        for level in range(cols.nlevels):
            rows.append([_clean(c[level]) for c in cols])
    else:
        rows.append([_clean(c) for c in cols])

    for rec in df.itertuples(index=False, name=None):
        rows.append([_clean(v) for v in rec])
    return rows


def _extract_pdfium_caption(
    pdf_page: Any,
    prev_ymax_tl: float,
    curr_ymin_tl: float,
) -> str:
    """Read short heading lines in the vertical band above a table (top-left coordinates)."""
    page_w, page_h = pdf_page.get_size()
    bottom_bl = max(0.0, page_h - curr_ymin_tl)
    top_bl = min(page_h, page_h - max(0.0, prev_ymax_tl))
    if top_bl <= bottom_bl:
        return ""
    tp = pdf_page.get_textpage()
    raw = tp.get_text_bounded(0.0, bottom_bl, page_w, top_bl)
    lines = [normalize_cell(line) for line in raw.splitlines()]
    heading_lines = [ln for ln in lines if ln and len(ln) <= 90]
    return " ".join(heading_lines)


def _run_gmft(
    manifest: dict[str, Any],
    pdf_dir: Path,
    threads: int,
) -> dict[str, Any]:
    import pypdfium2 as pdfium
    import torch
    from gmft.auto import AutoTableDetector, AutoTableFormatter
    from gmft.pdf_bindings import PyPDFium2Document

    torch.set_num_threads(threads)
    t0 = time.perf_counter()
    detector = AutoTableDetector()
    formatter = AutoTableFormatter()
    init_sec = time.perf_counter() - t0

    docs_out: dict[str, Any] = {}
    for ds in manifest["datasheets"]:
        pdf_path = pdf_dir / f"{ds['id']}_target.pdf"
        target_pages: list[int] = ds["target_pages"]
        ts = time.perf_counter()
        doc = PyPDFium2Document(str(pdf_path))
        pdf_doc = pdfium.PdfDocument(str(pdf_path))
        tables_by_page: dict[int, list[dict[str, Any]]] = {}
        prov_samples: list[dict[str, Any]] = []
        dropped_tables: list[dict[str, Any]] = []
        has_struct_boxes = False
        try:
            for local_idx, page in enumerate(doc):
                orig_p, err = resolve_provenance_page(local_idx + 1, target_pages)
                if orig_p is None:
                    dropped_tables.append({"reason": err or "invalid_page_provenance"})
                    continue
                cropped_list = sorted(detector.extract(page), key=lambda c: float(c.rect.bbox[1]))
                pdf_page = pdf_doc[local_idx]
                prev_ymax = 0.0
                for cropped in cropped_list:
                    ft = formatter.extract(cropped)
                    df = ft.df()
                    grid = _gmft_df_to_grid(df)
                    bbox = [round(float(v), 1) for v in cropped.rect.bbox]
                    caption = _extract_pdfium_caption(
                        pdf_page, prev_ymax, float(cropped.rect.bbox[1])
                    )
                    tables_by_page.setdefault(orig_p, []).append(
                        {"caption": caption, "bbox": bbox, "grid": grid}
                    )
                    preds = getattr(getattr(ft, "predictions", None), "tatr", None)
                    if isinstance(preds, dict) and preds.get("boxes"):
                        has_struct_boxes = True
                    prov_samples.append({"page": orig_p, "bbox": bbox})
                    prev_ymax = max(prev_ymax, float(cropped.rect.bbox[3]))
        finally:
            doc.close()
            pdf_doc.close()
        elapsed = time.perf_counter() - ts

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "dropped_tables": dropped_tables,
            "has_page_no": bool(prov_samples),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": False,
            "has_struct_boxes": has_struct_boxes,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
        print(
            f"  [gmft] {ds['id']}: {elapsed:.2f}s ({elapsed / len(target_pages):.2f}s/p) "
            f"tables={docs_out[ds['id']]['table_count']} dropped={len(dropped_tables)}",
            flush=True,
        )
    return {"init_sec": round(init_sec, 3), "docs": docs_out}


def _run_rapid_table(
    manifest: dict[str, Any],
    pdf_dir: Path,
    out_dir: Path,
    engine_name: str,
    threads: int,
) -> dict[str, Any]:
    import numpy as np
    import pypdfium2 as pdfium
    from rapid_layout import ModelType as LayoutModelType
    from rapid_layout import RapidLayout, RapidLayoutInput
    from rapid_table import ModelType as TableModelType
    from rapid_table import RapidTable, RapidTableInput
    from rapidocr import RapidOCR

    render_dpi = 200.0
    scale = render_dpi / 72.0
    title_classes = {"paragraph_title", "figure_title", "doc_title"}

    t0 = time.perf_counter()
    layout_engine = RapidLayout(
        cfg=RapidLayoutInput(
            model_type=LayoutModelType.PP_DOC_LAYOUTV2,
            engine_cfg={"intra_op_num_threads": threads},
        )
    )
    ocr_engine = RapidOCR(
        params={
            "Global.use_cls": False,
            "EngineConfig.onnxruntime.intra_op_num_threads": threads,
        }
    )
    table_engine = RapidTable(
        RapidTableInput(
            model_type=TableModelType.SLANETPLUS,
            use_ocr=True,
            engine_cfg={"intra_op_num_threads": threads},
            ocr_params={
                "Global.use_cls": False,
                "EngineConfig.onnxruntime.intra_op_num_threads": threads,
            },
        )
    )
    init_sec = time.perf_counter() - t0

    docs_out: dict[str, Any] = {}
    for ds in manifest["datasheets"]:
        pdf_path = pdf_dir / f"{ds['id']}_target.pdf"
        target_pages: list[int] = ds["target_pages"]
        ts = time.perf_counter()
        doc = pdfium.PdfDocument(str(pdf_path))
        tables_by_page: dict[int, list[dict[str, Any]]] = {}
        prov_samples: list[dict[str, Any]] = []
        dropped_tables: list[dict[str, Any]] = []
        has_cell_bbox = False
        try:
            for local_idx in range(len(doc)):
                orig_p, err = resolve_provenance_page(local_idx + 1, target_pages)
                if orig_p is None:
                    dropped_tables.append({"reason": err or "invalid_page_provenance"})
                    continue
                page_img = np.array(doc[local_idx].render(scale=scale).to_pil().convert("RGB"))
                h, w = page_img.shape[:2]
                lres = layout_engine(page_img)
                table_boxes: list[list[float]] = []
                title_boxes: list[list[float]] = []
                for cls_name, box in zip(
                    lres.class_names or [],
                    lres.boxes or [],
                    strict=False,
                ):
                    cls_lower = str(cls_name).lower()
                    coords = [float(v) for v in box]
                    if "table" in cls_lower:
                        table_boxes.append(coords)
                    elif cls_lower in title_classes:
                        title_boxes.append(coords)
                table_boxes.sort(key=lambda b: (b[1], b[0]))
                title_boxes.sort(key=lambda b: (b[1], b[0]))

                title_texts: list[tuple[float, str]] = []
                for tb in title_boxes:
                    tx1 = max(0, int(tb[0]) - 4)
                    ty1 = max(0, int(tb[1]) - 4)
                    tx2 = min(w, int(tb[2]) + 4)
                    ty2 = min(h, int(tb[3]) + 4)
                    if tx2 <= tx1 or ty2 <= ty1:
                        continue
                    ores = ocr_engine(page_img[ty1:ty2, tx1:tx2])
                    if ores and ores.txts:
                        txt = normalize_cell(" ".join(ores.txts))
                        if txt:
                            title_texts.append((0.5 * (tb[1] + tb[3]), txt))

                prev_y2 = 0.0
                for box in table_boxes:
                    x1 = max(0, int(box[0]) - 6)
                    y1 = max(0, int(box[1]) - 6)
                    x2 = min(w, int(box[2]) + 6)
                    y2 = min(h, int(box[3]) + 6)
                    if x2 <= x1 or y2 <= y1:
                        continue
                    caption = " ".join(
                        txt for mid_y, txt in title_texts if prev_y2 <= mid_y <= (box[1] + 8.0)
                    )
                    crop = page_img[y1:y2, x1:x2]
                    tres = table_engine(crop)
                    if tres.cell_bboxes and any(len(cb) > 0 for cb in tres.cell_bboxes):
                        has_cell_bbox = True
                    pdf_bbox = [round(v / scale, 1) for v in (x1, y1, x2, y2)]
                    for html_str in tres.pred_htmls or []:
                        for grid in parse_html_tables(html_str):
                            tables_by_page.setdefault(orig_p, []).append(
                                {"caption": caption, "bbox": pdf_bbox, "grid": grid}
                            )
                    prov_samples.append(
                        {"page": orig_p, "bbox": pdf_bbox, "cell_bbox": has_cell_bbox}
                    )
                    prev_y2 = max(prev_y2, box[3])
        finally:
            doc.close()
        elapsed = time.perf_counter() - ts

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "dropped_tables": dropped_tables,
            "has_page_no": bool(prov_samples),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": has_cell_bbox,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
        _flush_results(engine_name, threads, init_sec, manifest, docs_out, out_dir)
        print(
            f"  [{engine_name}] {ds['id']}: {elapsed:.2f}s ({elapsed / len(target_pages):.2f}s/p) "
            f"tables={docs_out[ds['id']]['table_count']} dropped={len(dropped_tables)}",
            flush=True,
        )
    return {"init_sec": round(init_sec, 3), "docs": docs_out}


def _worker_main(args: argparse.Namespace) -> int:
    _configure_cpu_env(args.threads)
    manifest = json.loads(Path(args.manifest).read_text(encoding="utf-8"))
    if args.datasheets:
        wanted = {x.strip() for x in args.datasheets.split(",") if x.strip()}
        manifest["datasheets"] = [d for d in manifest["datasheets"] if d["id"] in wanted]
    pdf_dir = Path(args.pdf_dir)
    out_dir = Path(args.out_dir)

    if args.engine == "docling":
        raw = _run_docling(manifest, pdf_dir, args.threads, do_ocr=False)
    elif args.engine == "docling_ocr":
        raw = _run_docling(manifest, pdf_dir, args.threads, do_ocr=True)
    elif args.engine == "mineru_flash":
        raw = _run_mineru(manifest, pdf_dir, out_dir, args.engine, args.threads, tier="flash")
    elif args.engine == "mineru":
        raw = _run_mineru(manifest, pdf_dir, out_dir, args.engine, args.threads, tier="standard")
    elif args.engine in ("paddleocr_vl", "ppstructure_v3"):
        raw = _run_paddle(manifest, pdf_dir, out_dir, args.threads, mode=args.engine)
    elif args.engine == "gmft":
        raw = _run_gmft(manifest, pdf_dir, args.threads)
    elif args.engine == "rapid_table":
        raw = _run_rapid_table(manifest, pdf_dir, out_dir, args.engine, args.threads)
    else:
        raise SystemExit(f"Unsupported engine: {args.engine}")

    _flush_results(args.engine, args.threads, raw["init_sec"], manifest, raw["docs"], out_dir)
    return 0


def _monitor_worker(cmd: list[str], env: dict[str, str], timeout_sec: int) -> tuple[int, float]:
    import psutil

    proc = subprocess.Popen(cmd, env=env)
    peak_rss = 0
    stop = threading.Event()

    def sample() -> None:
        nonlocal peak_rss
        while not stop.is_set():
            try:
                p = psutil.Process(proc.pid)
                rss = p.memory_info().rss
                for child in p.children(recursive=True):
                    with contextlib.suppress(psutil.Error):
                        rss += child.memory_info().rss
                peak_rss = max(peak_rss, rss)
            except psutil.Error:
                break
            stop.wait(0.05)

    t = threading.Thread(target=sample, daemon=True)
    t.start()
    try:
        rc = proc.wait(timeout=timeout_sec)
    except subprocess.TimeoutExpired:
        proc.kill()
        rc = 124
    finally:
        stop.set()
        t.join(timeout=2.0)
    return rc, round(peak_rss / (1024 * 1024), 1)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Benchmark datasheet PDF parsers on CPU")
    parser.add_argument(
        "--engine",
        required=True,
        choices=[
            "docling",
            "docling_ocr",
            "mineru",
            "mineru_flash",
            "paddleocr_vl",
            "ppstructure_v3",
            "gmft",
            "rapid_table",
        ],
    )
    parser.add_argument("--manifest", required=True)
    parser.add_argument("--pdf-dir", required=True)
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--threads", type=int, default=8)
    parser.add_argument("--timeout", type=int, default=1800)
    parser.add_argument("--datasheets", default="", help="Optional comma-separated datasheet IDs")
    parser.add_argument("--worker", action="store_true")
    args = parser.parse_args(argv)

    if args.worker:
        return _worker_main(args)

    cmd = [
        sys.executable,
        "-m",
        "benchmarks.run_benchmark",
        "--engine",
        args.engine,
        "--manifest",
        args.manifest,
        "--pdf-dir",
        args.pdf_dir,
        "--out-dir",
        args.out_dir,
        "--threads",
        str(args.threads),
        "--worker",
    ]
    if args.datasheets:
        cmd.extend(["--datasheets", args.datasheets])
    env = os.environ.copy()
    env["CUDA_VISIBLE_DEVICES"] = ""
    rc, peak_mb = _monitor_worker(cmd, env, args.timeout)
    out_file = Path(args.out_dir) / f"{args.engine}_result.json"
    if rc == 0 and out_file.exists():
        data = json.loads(out_file.read_text(encoding="utf-8"))
        data["peak_rss_mb"] = peak_mb
        out_file.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
        print(
            f"[{args.engine}] init={data['init_sec']}s peak_rss={peak_mb}MB "
            f"accuracy={data['total_matched']}/{data['total_checks']} ({data['accuracy_pct']}%)"
        )
    else:
        print(f"[{args.engine}] FAILED rc={rc} peak_rss={peak_mb}MB", file=sys.stderr)
    return rc


if __name__ == "__main__":
    raise SystemExit(main())
