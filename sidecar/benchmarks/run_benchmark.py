"""CPU benchmark harness for datasheet PDF parsers (Docling, PaddleOCR, MinerU, gmft, RapidTable).

Designed to run inside an engine-specific isolated Python 3.12 virtual environment
while keeping heavy ML imports lazy so the core sidecar CI stays lightweight.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

from benchmarks.scoring import evaluate_checks, parse_html_tables


def _configure_cpu_env(threads: int) -> None:
    os.environ["CUDA_VISIBLE_DEVICES"] = ""
    for key in ("OMP_NUM_THREADS", "MKL_NUM_THREADS", "OPENBLAS_NUM_THREADS", "CPU_NUM_THREADS"):
        os.environ[key] = str(threads)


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

        tables_by_page: dict[int, list[list[list[str]]]] = {}
        prov_samples: list[dict[str, Any]] = []
        has_cell_bbox = False
        for tbl in result.document.tables:
            grid, cell_bbox = _docling_table_to_grid(tbl)
            has_cell_bbox = has_cell_bbox or cell_bbox
            if tbl.prov:
                local_p = int(tbl.prov[0].page_no)
                orig_p = target_pages[local_p - 1] if 1 <= local_p <= len(target_pages) else local_p
                bbox = tbl.prov[0].bbox
                bbox_list = [round(bbox.l, 1), round(bbox.t, 1), round(bbox.r, 1), round(bbox.b, 1)]
                prov_samples.append({"page": orig_p, "bbox": bbox_list, "cell_bbox": cell_bbox})
            else:
                orig_p = target_pages[0]
            tables_by_page.setdefault(orig_p, []).append(grid)

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "has_page_no": bool(prov_samples),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": has_cell_bbox,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
    return {"init_sec": round(init_sec, 3), "docs": docs_out}


def _walk_mineru_tables(
    node: Any,
    page_idx: int,
    out: list[tuple[int, str, Any]],
) -> None:
    if isinstance(node, dict):
        cur_page = node.get("page_idx", page_idx)
        if not isinstance(cur_page, int):
            cur_page = page_idx
        btype = str(node.get("type") or "").lower()
        html_cand = (
            node.get("html")
            or node.get("table_body")
            or (node.get("content") if isinstance(node.get("content"), str) else "")
        )
        if (btype == "table" or "<table" in str(html_cand).lower()) and "<table" in str(
            html_cand
        ).lower():
            out.append((cur_page, str(html_cand), node.get("bbox")))
            return
        for val in node.values():
            _walk_mineru_tables(val, cur_page, out)
    elif isinstance(node, list):
        for item in node:
            _walk_mineru_tables(item, page_idx, out)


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
        tbp = {int(k): v for k, v in doc_rec["tables_by_page"].items()}
        checks = evaluate_checks(tbp, ds["checks"])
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
        found: list[tuple[int, str, Any]] = []
        pages_list = raw_dict.get("pages") or raw_dict.get("pdf_info") or []
        if isinstance(pages_list, list) and pages_list:
            for p_i, p_obj in enumerate(pages_list):
                p_idx = int(p_obj.get("page_idx", p_i)) if isinstance(p_obj, dict) else p_i
                _walk_mineru_tables(p_obj, p_idx, found)
        else:
            _walk_mineru_tables(raw_dict, 0, found)

        tables_by_page: dict[int, list[list[list[str]]]] = {}
        prov_samples: list[dict[str, Any]] = []
        for local_idx, html_body, bbox in found:
            orig_p = (
                target_pages[local_idx] if 0 <= local_idx < len(target_pages) else local_idx + 1
            )
            for g in parse_html_tables(html_body):
                tables_by_page.setdefault(orig_p, []).append(g)
            if bbox is not None:
                prov_samples.append({"page": orig_p, "bbox": bbox})

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "has_page_no": bool(pages_list),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": False,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
        _flush_results(engine_name, threads, init_sec, manifest, docs_out, out_dir)
        print(
            f"  [{engine_name}] {ds['id']}: {elapsed:.2f}s ({elapsed / len(target_pages):.2f}s/p) "
            f"tables={docs_out[ds['id']]['table_count']}",
            flush=True,
        )
    return {"init_sec": round(init_sec, 3), "docs": docs_out}


def _extract_paddle_tables(
    page_dict: dict[str, Any],
) -> tuple[list[list[list[str]]], list[Any], bool]:
    grids: list[list[list[str]]] = []
    bboxes: list[Any] = []
    has_cell_bbox = False
    for key in ("parsing_res_list", "table_res_list", "boxes"):
        blocks = page_dict.get(key) or []
        for blk in blocks:
            if not isinstance(blk, dict):
                continue
            label = str(blk.get("block_label") or blk.get("label") or "").lower()
            html = blk.get("block_content") or blk.get("pred_html") or blk.get("html") or ""
            if blk.get("cell_box_list") or blk.get("cell_box"):
                has_cell_bbox = True
            if label == "table" or "<table" in str(html).lower():
                parsed = parse_html_tables(str(html))
                grids.extend(parsed)
                bbox = blk.get("block_bbox") or blk.get("coordinate") or blk.get("bbox")
                if bbox is not None:
                    bboxes.append(bbox)
    return grids, bboxes, has_cell_bbox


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

        tables_by_page: dict[int, list[list[list[str]]]] = {}
        prov_samples: list[dict[str, Any]] = []
        has_cell_bbox = False
        for idx, res in enumerate(results):
            page_dict = getattr(res, "json", None)
            if callable(page_dict):
                page_dict = page_dict()
            if isinstance(page_dict, dict) and "res" in page_dict:
                page_dict = page_dict["res"]
            if not isinstance(page_dict, dict):
                continue
            p_idx = int(page_dict.get("page_index") or idx)
            orig_p = target_pages[p_idx] if 0 <= p_idx < len(target_pages) else p_idx + 1
            grids, bboxes, cell_bbox = _extract_paddle_tables(page_dict)
            has_cell_bbox = has_cell_bbox or cell_bbox
            for g in grids:
                tables_by_page.setdefault(orig_p, []).append(g)
            for b in bboxes:
                prov_samples.append({"page": orig_p, "bbox": b})

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "has_page_no": bool(results),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": has_cell_bbox,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
        _flush_results(mode, threads, init_sec, manifest, docs_out, out_dir)
        print(
            f"  [{mode}] {ds['id']}: {elapsed:.2f}s ({elapsed / len(target_pages):.2f}s/p) "
            f"tables={docs_out[ds['id']]['table_count']}",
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


def _run_gmft(
    manifest: dict[str, Any],
    pdf_dir: Path,
    threads: int,
) -> dict[str, Any]:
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
        tables_by_page: dict[int, list[list[list[str]]]] = {}
        prov_samples: list[dict[str, Any]] = []
        has_struct_boxes = False
        try:
            for local_idx, page in enumerate(doc):
                orig_p = (
                    target_pages[local_idx] if 0 <= local_idx < len(target_pages) else local_idx + 1
                )
                for cropped in detector.extract(page):
                    ft = formatter.extract(cropped)
                    df = ft.df()
                    grid = _gmft_df_to_grid(df)
                    tables_by_page.setdefault(orig_p, []).append(grid)
                    bbox = [round(float(v), 1) for v in cropped.rect.bbox]
                    preds = getattr(getattr(ft, "predictions", None), "tatr", None)
                    if isinstance(preds, dict) and preds.get("boxes"):
                        has_struct_boxes = True
                    prov_samples.append({"page": orig_p, "bbox": bbox})
        finally:
            doc.close()
        elapsed = time.perf_counter() - ts

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "has_page_no": bool(target_pages),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": False,
            "has_struct_boxes": has_struct_boxes,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
        print(
            f"  [gmft] {ds['id']}: {elapsed:.2f}s ({elapsed / len(target_pages):.2f}s/p) "
            f"tables={docs_out[ds['id']]['table_count']}",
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

    render_dpi = 200.0
    scale = render_dpi / 72.0
    t0 = time.perf_counter()
    layout_engine = RapidLayout(
        cfg=RapidLayoutInput(
            model_type=LayoutModelType.PP_DOC_LAYOUTV2,
            engine_cfg={"intra_op_num_threads": threads},
        )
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
        tables_by_page: dict[int, list[list[list[str]]]] = {}
        prov_samples: list[dict[str, Any]] = []
        has_cell_bbox = False
        try:
            for local_idx in range(len(doc)):
                orig_p = (
                    target_pages[local_idx] if 0 <= local_idx < len(target_pages) else local_idx + 1
                )
                page_img = np.array(doc[local_idx].render(scale=scale).to_pil().convert("RGB"))
                h, w = page_img.shape[:2]
                lres = layout_engine(page_img)
                table_boxes: list[list[float]] = []
                for cls_name, box in zip(
                    lres.class_names or [],
                    lres.boxes or [],
                    strict=False,
                ):
                    if "table" in str(cls_name).lower():
                        table_boxes.append([float(v) for v in box])
                table_boxes.sort(key=lambda b: (b[1], b[0]))

                for box in table_boxes:
                    x1 = max(0, int(box[0]) - 6)
                    y1 = max(0, int(box[1]) - 6)
                    x2 = min(w, int(box[2]) + 6)
                    y2 = min(h, int(box[3]) + 6)
                    if x2 <= x1 or y2 <= y1:
                        continue
                    crop = page_img[y1:y2, x1:x2]
                    tres = table_engine(crop)
                    if tres.cell_bboxes and any(len(cb) > 0 for cb in tres.cell_bboxes):
                        has_cell_bbox = True
                    for html_str in tres.pred_htmls or []:
                        for grid in parse_html_tables(html_str):
                            tables_by_page.setdefault(orig_p, []).append(grid)
                    pdf_bbox = [round(v / scale, 1) for v in (x1, y1, x2, y2)]
                    prov_samples.append(
                        {"page": orig_p, "bbox": pdf_bbox, "cell_bbox": has_cell_bbox}
                    )
        finally:
            doc.close()
        elapsed = time.perf_counter() - ts

        docs_out[ds["id"]] = {
            "pages": len(target_pages),
            "elapsed_sec": round(elapsed, 3),
            "sec_per_page": round(elapsed / len(target_pages), 3),
            "table_count": sum(len(v) for v in tables_by_page.values()),
            "has_page_no": bool(target_pages),
            "has_table_bbox": bool(prov_samples),
            "has_cell_bbox": has_cell_bbox,
            "prov_samples": prov_samples[:3],
            "tables_by_page": {str(k): v for k, v in tables_by_page.items()},
        }
        _flush_results(engine_name, threads, init_sec, manifest, docs_out, out_dir)
        print(
            f"  [{engine_name}] {ds['id']}: {elapsed:.2f}s ({elapsed / len(target_pages):.2f}s/p) "
            f"tables={docs_out[ds['id']]['table_count']}",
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
