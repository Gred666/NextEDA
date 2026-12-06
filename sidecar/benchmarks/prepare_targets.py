"""Verify raw datasheet PDF SHA-256 digests and slice manifest target pages.

Run from ``sidecar/`` inside an environment with ``pypdfium2`` installed:

    python -m benchmarks.prepare_targets \
      --manifest benchmarks/datasheets.json \
      --raw-pdf-dir <raw-pdf-dir> \
      --out-dir <target-pdf-dir>
"""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
from typing import Any


def verify_raw_pdf(pdf_path: Path, expected_bytes: int, expected_sha256: str) -> None:
    """Verify file existence, byte size, and SHA-256 hash against the manifest."""
    if not pdf_path.is_file():
        raise FileNotFoundError(f"Missing datasheet PDF: {pdf_path}")
    actual_bytes = pdf_path.stat().st_size
    if actual_bytes != expected_bytes:
        raise ValueError(
            f"Byte size mismatch for {pdf_path.name}: expected {expected_bytes}, got {actual_bytes}"
        )
    digest = hashlib.sha256()
    with pdf_path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    actual_sha = digest.hexdigest()
    if actual_sha != expected_sha256.lower():
        raise ValueError(
            f"SHA-256 mismatch for {pdf_path.name}: expected {expected_sha256}, got {actual_sha}"
        )


def slice_target_pages(src_pdf: Path, target_pages_1based: list[int], out_pdf: Path) -> None:
    """Extract 1-based target pages in exact manifest order into ``out_pdf``."""
    import pypdfium2 as pdfium

    src = pdfium.PdfDocument(str(src_pdf))
    dst = pdfium.PdfDocument.new()
    try:
        total_pages = len(src)
        zero_based = [p - 1 for p in target_pages_1based]
        for idx, page_no in zip(zero_based, target_pages_1based, strict=True):
            if not (0 <= idx < total_pages):
                raise ValueError(
                    f"Target page {page_no} out of range for {src_pdf.name} (pages={total_pages})"
                )
        dst.import_pages(src, pages=zero_based)
        out_pdf.parent.mkdir(parents=True, exist_ok=True)
        dst.save(str(out_pdf))
    finally:
        dst.close()
        src.close()


def prepare_all(manifest: dict[str, Any], raw_pdf_dir: Path, out_dir: Path) -> list[Path]:
    """Verify all raw PDFs and write ``<id>_target.pdf`` files in manifest order."""
    written: list[Path] = []
    for ds in manifest["datasheets"]:
        raw_path = raw_pdf_dir / str(ds["filename"])
        verify_raw_pdf(raw_path, int(ds["bytes"]), str(ds["sha256"]))
        out_path = out_dir / f"{ds['id']}_target.pdf"
        slice_target_pages(raw_path, [int(p) for p in ds["target_pages"]], out_path)
        written.append(out_path)
        print(
            f"OK {ds['id']}: verified {ds['sha256'][:12]} "
            f"-> {out_path.name} (pages={ds['target_pages']})"
        )
    return written


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify raw datasheet PDF SHA-256 hashes and generate <id>_target.pdf slices."
    )
    parser.add_argument("--manifest", default="benchmarks/datasheets.json")
    parser.add_argument("--raw-pdf-dir", required=True)
    parser.add_argument("--out-dir", required=True)
    args = parser.parse_args(argv)

    manifest = json.loads(Path(args.manifest).read_text(encoding="utf-8"))
    prepare_all(manifest, Path(args.raw_pdf_dir), Path(args.out_dir))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
