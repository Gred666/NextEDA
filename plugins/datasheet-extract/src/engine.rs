//! Pure-Rust dual-engine PDF datasheet analyzer (`pdfplumber 0.4.1` + `hayro 0.10.0`).

use crate::io::{LoadedPdf, write_run_file};
use crate::{
    DEFAULT_DPI, MAX_AUTO_CROPS_PER_PAGE, MAX_CROP_PIXELS, MAX_CROP_SIDE_PX, MAX_DPI,
    MAX_EXTRACT_PAGES, MAX_PAGE_CELLS, MAX_PAGE_RESULT_BYTES, MAX_PDF_PAGES,
    MAX_TEXT_BYTES_PER_PAGE, MIN_DPI,
};
use anyhow::{Context, Result, anyhow, ensure};
use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context as InterpretContext, Device, DrawMode, DrawProps, Image,
    ImageDrawProps, InterpreterCache, InterpreterSettings, SoftMask, interpret_page,
};
use hayro::hayro_syntax::Pdf as HayroPdf;
use hayro::kurbo::{Affine, BezPath, Point, Rect};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};
use hayro_cmap::BfString;
use nexteda_plugin_sdk::EvidenceSource;
use pdfplumber::{Pdf as PlumberPdf, TableSettings, TextOptions};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextLayerState {
    Ok,
    None,
    Garbled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgreementState {
    Agreed,
    Differ,
    Single,
    TextConflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextCheckState {
    Match,
    TextConflict,
    TextUnverifiable,
    NoTextLayer,
    Garbled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParserInfo {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanPageInfo {
    pub page: usize,
    pub width_pt: f64,
    pub height_pt: f64,
    pub text_layer: TextLayerState,
    pub char_count: usize,
    pub image_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetCandidate {
    pub page: usize,
    pub category: String,
    pub matched_keywords: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub sha256: String,
    pub bytes: u64,
    pub page_count: usize,
    pub parsers: Vec<ParserInfo>,
    pub pages: Vec<ScanPageInfo>,
    pub target_candidates: Vec<TargetCandidate>,
    pub file: String,
    pub paths_relative_to_run_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactRecord {
    pub id: String,
    pub page: usize,
    pub table_index: Option<usize>,
    pub row_index: Option<usize>,
    pub col_index: Option<usize>,
    pub column_header: Option<String>,
    pub row_label: Option<String>,
    pub value: String,
    pub path1_raw: String,
    pub path2_raw: String,
    pub cell_bbox_pt: Option<[f64; 4]>,
    pub row_bbox_pt: Option<[f64; 4]>,
    pub text_layer: TextLayerState,
    pub agreement: AgreementState,
    pub text_check: TextCheckState,
    pub evidence_source: EvidenceSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageSummary {
    pub page: usize,
    pub text_layer: TextLayerState,
    pub table_count: usize,
    pub cell_count: usize,
    pub agreed_count: usize,
    pub unverified_count: usize,
    pub oversize: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractSummary {
    pub agreed: usize,
    pub unverified: usize,
    pub scanned_pages: usize,
    pub garbled_pages: usize,
    pub oversize_pages: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractReport {
    pub sha256: String,
    pub page_count: usize,
    pub read_pages: Vec<usize>,
    pub unread_notice: String,
    pub parsers: Vec<ParserInfo>,
    pub summary: ExtractSummary,
    pub page_summaries: Vec<PageSummary>,
    pub facts: Vec<FactRecord>,
    pub files: Vec<String>,
    pub paths_relative_to_run_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CropReport {
    pub sha256: String,
    pub page: usize,
    pub dpi: u32,
    pub bbox_pt: [f64; 4],
    pub width_px: u32,
    pub height_px: u32,
    pub file: String,
    pub paths_relative_to_run_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageTextEntry {
    pub page: usize,
    pub text_layer: TextLayerState,
    pub truncated: bool,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadTextReport {
    pub sha256: String,
    pub page_count: usize,
    pub read_pages: Vec<usize>,
    pub evidence_source: EvidenceSource,
    pub pages: Vec<PageTextEntry>,
}

#[derive(Debug, Clone)]
pub struct ExtractOptions {
    pub pages: Vec<usize>,
    pub crop_on_disagree: bool,
    pub dpi: u32,
}

impl Default for ExtractOptions {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            crop_on_disagree: true,
            dpi: DEFAULT_DPI,
        }
    }
}

/// Opened PDF backed by both independent engines over the exact same verified byte slice.
pub struct DualPdf {
    loaded: LoadedPdf,
    plumber: PlumberPdf,
    hayro: HayroPdf,
    page_count: usize,
}

pub type Path2Override<'a> = &'a dyn Fn(usize, usize, usize, &str) -> Option<String>;

impl DualPdf {
    pub fn open(loaded: LoadedPdf) -> Result<Self> {
        let plumber = PlumberPdf::open_bytes(&loaded.bytes, None)
            .map_err(|e| anyhow!("Path 1 (pdfplumber) rejected PDF (corrupt or encrypted): {e}"))?;
        let hayro = HayroPdf::new(loaded.bytes.clone())
            .map_err(|e| anyhow!("Path 2 (hayro) rejected PDF (corrupt or encrypted): {e}"))?;

        let p1_pages = plumber.pages().len();
        let p2_pages = hayro.pages().len();
        ensure!(
            p1_pages > 0 && p2_pages > 0,
            "PDF contains zero readable pages"
        );
        ensure!(
            p1_pages == p2_pages,
            "dual parser page count mismatch: pdfplumber={p1_pages} hayro={p2_pages}"
        );
        ensure!(
            p1_pages <= MAX_PDF_PAGES,
            "PDF has {p1_pages} pages, exceeding limit of {MAX_PDF_PAGES}"
        );

        Ok(Self {
            loaded,
            plumber,
            hayro,
            page_count: p1_pages,
        })
    }

    pub fn sha256(&self) -> &str {
        &self.loaded.sha256
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    pub fn parsers() -> Vec<ParserInfo> {
        vec![
            ParserInfo {
                id: "pdfplumber".to_owned(),
                version: "0.4.1".to_owned(),
            },
            ParserInfo {
                id: "hayro".to_owned(),
                version: "0.10.0".to_owned(),
            },
        ]
    }

    /// Scan all pages for text-layer health and target datasheet sections, writing `scan.json`.
    pub fn scan(&self, run_dir: &Path) -> Result<ScanReport> {
        let mut pages = Vec::with_capacity(self.page_count);
        let mut candidates = Vec::new();
        let interp_settings = InterpreterSettings::default();
        let interp_cache = InterpreterCache::new();

        for idx in 0..self.page_count {
            let page_num = idx + 1;
            let p1 = self
                .plumber
                .pages()
                .get(idx)
                .map_err(|e| anyhow!("pdfplumber failed on page {page_num}: {e}"))?;
            let p1_text = p1.extract_text(&TextOptions::default());
            let p2_glyphs =
                collect_hayro_glyphs(&self.hayro.pages()[idx], &interp_cache, &interp_settings);
            let p2_text = glyphs_to_plain_text(&p2_glyphs.glyphs);
            let text_layer = classify_text_layer(&p1_text, &p2_text);

            let combined_text = format!("{p1_text}\n{p2_text}");
            for (category, matched) in detect_target_categories(&combined_text) {
                candidates.push(TargetCandidate {
                    page: page_num,
                    category,
                    matched_keywords: matched,
                });
            }

            pages.push(ScanPageInfo {
                page: page_num,
                width_pt: round2(p1.width()),
                height_pt: round2(p1.height()),
                text_layer,
                char_count: p1.chars().len().max(p2_glyphs.glyphs.len()),
                image_count: p1.images().len().max(p2_glyphs.image_count),
            });
        }

        let mut report = ScanReport {
            sha256: self.loaded.sha256.clone(),
            bytes: self.loaded.byte_len,
            page_count: self.page_count,
            parsers: Self::parsers(),
            pages,
            target_candidates: candidates,
            file: "scan.json".to_owned(),
            paths_relative_to_run_dir: true,
        };
        let payload = serde_json::to_vec_pretty(&report)?;
        report.file = write_run_file(run_dir, "scan.json", &payload)?;
        Ok(report)
    }

    /// Read plain UTF-8 text per requested page (capped at 200 KiB/page).
    pub fn read_text(&self, requested_pages: &[usize]) -> Result<ReadTextReport> {
        let pages_list =
            normalize_requested_pages(requested_pages, self.page_count, MAX_PDF_PAGES)?;
        let interp_settings = InterpreterSettings::default();
        let interp_cache = InterpreterCache::new();
        let mut out_pages = Vec::with_capacity(pages_list.len());

        for page_num in &pages_list {
            let idx = page_num - 1;
            let p1 = self
                .plumber
                .pages()
                .get(idx)
                .map_err(|e| anyhow!("pdfplumber failed on page {page_num}: {e}"))?;
            let p1_text = p1.extract_text(&TextOptions::default());
            let p2_glyphs =
                collect_hayro_glyphs(&self.hayro.pages()[idx], &interp_cache, &interp_settings);
            let p2_text = glyphs_to_plain_text(&p2_glyphs.glyphs);
            let text_layer = classify_text_layer(&p1_text, &p2_text);
            let preferred = if p1_text.trim().is_empty() && !p2_text.trim().is_empty() {
                p2_text
            } else {
                p1_text
            };
            let (text, truncated) = truncate_utf8(&preferred, MAX_TEXT_BYTES_PER_PAGE);
            out_pages.push(PageTextEntry {
                page: *page_num,
                text_layer,
                truncated,
                text,
            });
        }

        Ok(ReadTextReport {
            sha256: self.loaded.sha256.clone(),
            page_count: self.page_count,
            read_pages: pages_list,
            evidence_source: EvidenceSource::Unverified,
            pages: out_pages,
        })
    }

    /// Render a full page or cropped bbox to PNG at `dpi` into `run_dir/crops/p<page>.png`.
    pub fn crop(
        &self,
        run_dir: &Path,
        page_num: usize,
        bbox_pt: Option<[f64; 4]>,
        dpi: u32,
    ) -> Result<CropReport> {
        ensure!(
            (1..=self.page_count).contains(&page_num),
            "page {page_num} out of bounds (1..={})",
            self.page_count
        );
        validate_dpi(dpi)?;
        let idx = page_num - 1;
        let hayro_page = &self.hayro.pages()[idx];
        let rel = format!("crops/p{page_num}.png");
        let render_cache = RenderCache::new();
        let rendered = render_crop_to_file(hayro_page, &render_cache, bbox_pt, dpi, run_dir, &rel)?;
        Ok(CropReport {
            sha256: self.loaded.sha256.clone(),
            page: page_num,
            dpi,
            bbox_pt: rendered.bbox_pt,
            width_px: rendered.width_px,
            height_px: rendered.height_px,
            file: rendered.rel_path,
            paths_relative_to_run_dir: true,
        })
    }

    /// Dual-engine table extraction & cross-verification on 1..=8 requested pages.
    pub fn extract(&self, run_dir: &Path, opts: &ExtractOptions) -> Result<ExtractReport> {
        validate_dpi(opts.dpi)?;
        let pages_list =
            normalize_requested_pages(&opts.pages, self.page_count, MAX_EXTRACT_PAGES)?;
        self.extract_with_override(run_dir, &pages_list, opts.crop_on_disagree, opts.dpi, None)
    }

    /// Internal hook allowing unit tests to inject Path 2 disagreement deterministically.
    pub fn extract_with_override(
        &self,
        run_dir: &Path,
        pages_list: &[usize],
        crop_on_disagree: bool,
        dpi: u32,
        path2_override: Option<Path2Override<'_>>,
    ) -> Result<ExtractReport> {
        let interp_settings = InterpreterSettings::default();
        let interp_cache = InterpreterCache::new();
        let render_cache = RenderCache::new();
        let mut all_facts = Vec::new();
        let mut page_summaries = Vec::with_capacity(pages_list.len());
        let mut files = Vec::new();

        let mut agreed_total = 0usize;
        let mut unverified_total = 0usize;
        let mut scanned_pages = 0usize;
        let mut garbled_pages = 0usize;
        let mut oversize_pages = 0usize;

        for &page_num in pages_list {
            let idx = page_num - 1;
            let p1_page = self
                .plumber
                .pages()
                .get(idx)
                .map_err(|e| anyhow!("pdfplumber failed on page {page_num}: {e}"))?;
            let hayro_page = &self.hayro.pages()[idx];

            let p1_text = p1_page.extract_text(&TextOptions::default());
            let p2_collected = collect_hayro_glyphs(hayro_page, &interp_cache, &interp_settings);
            let p2_text = glyphs_to_plain_text(&p2_collected.glyphs);
            let text_layer = classify_text_layer(&p1_text, &p2_text);

            if text_layer == TextLayerState::None {
                scanned_pages += 1;
            } else if text_layer == TextLayerState::Garbled {
                garbled_pages += 1;
            }

            let tables = p1_page.find_tables(&TableSettings::default());
            let total_cells: usize = tables.iter().map(|t| t.cells.len()).sum();

            if total_cells > MAX_PAGE_CELLS {
                oversize_pages += 1;
                if crop_on_disagree {
                    let rel = format!("crops/p{page_num}_oversize.png");
                    let rendered =
                        render_crop_to_file(hayro_page, &render_cache, None, dpi, run_dir, &rel)?;
                    files.push(rendered.rel_path);
                }
                page_summaries.push(PageSummary {
                    page: page_num,
                    text_layer,
                    table_count: tables.len(),
                    cell_count: total_cells,
                    agreed_count: 0,
                    unverified_count: 0,
                    oversize: true,
                });
                continue;
            }

            let mut page_facts = Vec::new();
            let mut page_crops: BTreeMap<String, String> = BTreeMap::new();
            let (page_w, page_h) = hayro_page.render_dimensions();
            let page_w = f64::from(page_w);
            let page_h = f64::from(page_h);

            if text_layer != TextLayerState::Ok && tables.is_empty() {
                let crop_file = if crop_on_disagree {
                    let rel = format!("crops/p{page_num}_full.png");
                    let rendered =
                        render_crop_to_file(hayro_page, &render_cache, None, dpi, run_dir, &rel)?;
                    files.push(rendered.rel_path.clone());
                    Some(rendered.rel_path)
                } else {
                    None
                };
                let (agreement, text_check, note) = match text_layer {
                    TextLayerState::None => (
                        AgreementState::Single,
                        TextCheckState::NoTextLayer,
                        "page has no readable text layer (scanned/image-only); inspect PNG crop",
                    ),
                    TextLayerState::Garbled => (
                        AgreementState::TextConflict,
                        TextCheckState::Garbled,
                        "page contains garbled/replacement/PUA glyphs; inspect PNG crop",
                    ),
                    TextLayerState::Ok => unreachable!(),
                };
                page_facts.push(FactRecord {
                    id: format!("p{page_num}_page"),
                    page: page_num,
                    table_index: None,
                    row_index: None,
                    col_index: None,
                    column_header: None,
                    row_label: None,
                    value: String::new(),
                    path1_raw: p1_text.chars().take(120).collect(),
                    path2_raw: p2_text.chars().take(120).collect(),
                    cell_bbox_pt: Some([0.0, 0.0, round2(page_w), round2(page_h)]),
                    row_bbox_pt: Some([0.0, 0.0, round2(page_w), round2(page_h)]),
                    text_layer,
                    agreement,
                    text_check,
                    evidence_source: EvidenceSource::Unverified,
                    crop_file,
                    note: Some(note.to_owned()),
                });
            }

            for (t_idx, table) in tables.iter().enumerate() {
                let headers: Vec<String> = table
                    .rows
                    .first()
                    .map(|row| {
                        row.iter()
                            .map(|c| collapse_ws(c.text.as_deref().unwrap_or("")))
                            .collect()
                    })
                    .unwrap_or_default();

                for (r_idx, row) in table.rows.iter().enumerate() {
                    let row_label = row
                        .first()
                        .and_then(|c| c.text.as_deref())
                        .map(collapse_ws)
                        .filter(|s| !s.is_empty());

                    let row_bbox = compute_row_bbox(row, &table.bbox);

                    for (c_idx, cell) in row.iter().enumerate() {
                        let p1_raw = cell.text.as_deref().unwrap_or("").trim();
                        if p1_raw.is_empty() {
                            continue;
                        }
                        let cell_bbox = [
                            round2(cell.bbox.x0),
                            round2(cell.bbox.top),
                            round2(cell.bbox.x1),
                            round2(cell.bbox.bottom),
                        ];
                        let p2_raw = match path2_override
                            .and_then(|f| f(page_num, t_idx, r_idx * 1000 + c_idx, p1_raw))
                        {
                            Some(injected) => injected,
                            None => extract_glyphs_in_bbox(&p2_collected.glyphs, cell.bbox),
                        };

                        let (agreement, text_check, evidence_source, note) =
                            evaluate_cell_agreement(text_layer, p1_raw, &p2_raw);

                        let mut crop_file = None;
                        let mut final_note = note;
                        if evidence_source == EvidenceSource::Unverified && crop_on_disagree {
                            let row_key = format!("p{page_num}_t{t_idx}_r{r_idx}");
                            if let Some(existing) = page_crops.get(&row_key) {
                                crop_file = Some(existing.clone());
                            } else if page_crops.len() < MAX_AUTO_CROPS_PER_PAGE {
                                let inflated = inflate_and_clamp(row_bbox, 8.0, page_w, page_h);
                                let rel = format!("crops/{row_key}.png");
                                let rendered = render_crop_to_file(
                                    hayro_page,
                                    &render_cache,
                                    Some(inflated),
                                    dpi,
                                    run_dir,
                                    &rel,
                                )?;
                                page_crops.insert(row_key, rendered.rel_path.clone());
                                files.push(rendered.rel_path.clone());
                                crop_file = Some(rendered.rel_path);
                            } else {
                                final_note = Some(format!(
                                    "{}; per-page auto-crop cap ({MAX_AUTO_CROPS_PER_PAGE}) reached, use datasheet_crop for this bbox",
                                    final_note.unwrap_or_default()
                                ));
                            }
                        }

                        page_facts.push(FactRecord {
                            id: format!("p{page_num}_t{t_idx}_r{r_idx}_c{c_idx}"),
                            page: page_num,
                            table_index: Some(t_idx),
                            row_index: Some(r_idx),
                            col_index: Some(c_idx),
                            column_header: headers.get(c_idx).cloned().filter(|s| !s.is_empty()),
                            row_label: row_label.clone(),
                            value: collapse_ws(p1_raw),
                            path1_raw: p1_raw.to_owned(),
                            path2_raw: p2_raw,
                            cell_bbox_pt: Some(cell_bbox),
                            row_bbox_pt: Some(row_bbox),
                            text_layer,
                            agreement,
                            text_check,
                            evidence_source,
                            crop_file,
                            note: final_note,
                        });
                    }
                }
            }

            let serialized_page_bytes = serde_json::to_vec(&page_facts)?.len();
            if serialized_page_bytes > MAX_PAGE_RESULT_BYTES {
                oversize_pages += 1;
                page_summaries.push(PageSummary {
                    page: page_num,
                    text_layer,
                    table_count: tables.len(),
                    cell_count: total_cells,
                    agreed_count: 0,
                    unverified_count: 0,
                    oversize: true,
                });
                continue;
            }

            let page_agreed = page_facts
                .iter()
                .filter(|f| f.evidence_source == EvidenceSource::Datasheet)
                .count();
            let page_unverified = page_facts.len() - page_agreed;
            agreed_total += page_agreed;
            unverified_total += page_unverified;

            page_summaries.push(PageSummary {
                page: page_num,
                text_layer,
                table_count: tables.len(),
                cell_count: total_cells,
                agreed_count: page_agreed,
                unverified_count: page_unverified,
                oversize: false,
            });
            all_facts.extend(page_facts);
        }

        let unread_count = self.page_count.saturating_sub(pages_list.len());
        let unread_notice = format!(
            "Read {} of {} pages ({:?}); {} unread pages were not extracted and contain no facts.",
            pages_list.len(),
            self.page_count,
            pages_list,
            unread_count
        );

        let mut report = ExtractReport {
            sha256: self.loaded.sha256.clone(),
            page_count: self.page_count,
            read_pages: pages_list.to_vec(),
            unread_notice,
            parsers: Self::parsers(),
            summary: ExtractSummary {
                agreed: agreed_total,
                unverified: unverified_total,
                scanned_pages,
                garbled_pages,
                oversize_pages,
            },
            page_summaries,
            facts: all_facts,
            files: Vec::new(),
            paths_relative_to_run_dir: true,
        };

        files.insert(0, "extract.json".to_owned());
        report.files = files;
        let payload = serde_json::to_vec_pretty(&report)?;
        write_run_file(run_dir, "extract.json", &payload)?;
        Ok(report)
    }
}

struct PositionedText {
    x: f64,
    y: f64,
    text: String,
}

struct CollectedHayroPage {
    glyphs: Vec<PositionedText>,
    image_count: usize,
}

struct GlyphCollectorDevice {
    glyphs: Vec<PositionedText>,
    image_count: usize,
}

impl<'a> Device<'a> for GlyphCollectorDevice {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_glyph_run(&mut self, glyph_run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        for pg in glyph_run.glyphs() {
            let Some(bf) = pg.as_unicode() else {
                continue;
            };
            let text = match bf {
                BfString::Char(c) => c.to_string(),
                BfString::String(s) => s,
            };
            if text.is_empty() {
                continue;
            }
            let total = props.transform * pg.transform();
            let pt = total * Point::ORIGIN;
            self.glyphs.push(PositionedText {
                x: pt.x,
                y: pt.y,
                text,
            });
        }
    }
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {
        self.image_count += 1;
    }
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

fn collect_hayro_glyphs<'a>(
    page: &'a hayro::hayro_syntax::page::Page<'a>,
    cache: &InterpreterCache<'a>,
    settings: &InterpreterSettings,
) -> CollectedHayroPage {
    let (w, h) = page.render_dimensions();
    let initial = page.initial_transform(true).to_kurbo();
    let mut ctx = InterpretContext::new(
        initial,
        Rect::new(0.0, 0.0, f64::from(w), f64::from(h)),
        cache,
        page.xref(),
        settings.clone(),
    );
    let mut device = GlyphCollectorDevice {
        glyphs: Vec::new(),
        image_count: 0,
    };
    interpret_page(page, &mut ctx, &mut device);
    CollectedHayroPage {
        glyphs: device.glyphs,
        image_count: device.image_count,
    }
}

fn glyphs_to_plain_text(glyphs: &[PositionedText]) -> String {
    let mut out = String::new();
    for g in glyphs {
        out.push_str(&g.text);
    }
    out
}

fn extract_glyphs_in_bbox(glyphs: &[PositionedText], bbox: pdfplumber::BBox) -> String {
    const PAD_X: f64 = 2.5;
    const PAD_Y: f64 = 3.5;
    let mut inside: Vec<&PositionedText> = glyphs
        .iter()
        .filter(|g| {
            g.x >= bbox.x0 - PAD_X
                && g.x <= bbox.x1 + PAD_X
                && g.y >= bbox.top - PAD_Y
                && g.y <= bbox.bottom + PAD_Y
        })
        .collect();
    if inside.is_empty() {
        return String::new();
    }
    inside.sort_by(|a, b| {
        if (a.y - b.y).abs() <= 3.0 {
            a.x.total_cmp(&b.x)
        } else {
            a.y.total_cmp(&b.y)
        }
    });
    let mut out = String::new();
    let mut prev_y: Option<f64> = None;
    for g in inside {
        if let Some(py) = prev_y
            && (g.y - py).abs() > 3.5
            && !out.ends_with(' ')
        {
            out.push(' ');
        }
        out.push_str(&g.text);
        prev_y = Some(g.y);
    }
    collapse_ws(&out)
}

pub fn has_garbled_glyph(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c, '\u{FFFD}' | '\u{FFFE}' | '\u{E000}'..='\u{F8FF}')
            || (c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    })
}

pub fn classify_text_layer(p1_text: &str, p2_text: &str) -> TextLayerState {
    if has_garbled_glyph(p1_text) || has_garbled_glyph(p2_text) {
        return TextLayerState::Garbled;
    }
    if p1_text.trim().is_empty() && p2_text.trim().is_empty() {
        return TextLayerState::None;
    }
    TextLayerState::Ok
}

/// Normalize text for dual-parser comparison while preserving digits, signs, decimal points,
/// unit prefixes (`u`/`m`/`k`/`M`/`G`), and identifiers.
pub fn normalize_for_compare(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '\u{2212}' | '\u{2013}' | '\u{2014}' => out.push('-'),
            '\u{00B5}' | '\u{03BC}' => out.push('u'),
            '\u{2126}' | '\u{03A9}' => out.push_str("ohm"),
            '\u{00A0}' | '\u{2009}' | '\u{200B}' | '\u{FEFF}' => out.push(' '),
            other if other.is_whitespace() => out.push(' '),
            other => out.push(other),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join("")
}

pub fn evaluate_cell_agreement(
    text_layer: TextLayerState,
    p1_raw: &str,
    p2_raw: &str,
) -> (
    AgreementState,
    TextCheckState,
    EvidenceSource,
    Option<String>,
) {
    if text_layer == TextLayerState::None {
        return (
            AgreementState::Single,
            TextCheckState::NoTextLayer,
            EvidenceSource::Unverified,
            Some("page has no text layer".to_owned()),
        );
    }
    if text_layer == TextLayerState::Garbled
        || has_garbled_glyph(p1_raw)
        || has_garbled_glyph(p2_raw)
    {
        return (
            AgreementState::TextConflict,
            TextCheckState::Garbled,
            EvidenceSource::Unverified,
            Some("garbled glyph detected in page or cell".to_owned()),
        );
    }
    let n1 = normalize_for_compare(p1_raw);
    let n2 = normalize_for_compare(p2_raw);
    if n2.is_empty() {
        return (
            AgreementState::Single,
            TextCheckState::TextUnverifiable,
            EvidenceSource::Unverified,
            Some("Path 2 (hayro) found no glyphs inside cell bbox".to_owned()),
        );
    }
    if n1 == n2 {
        return (
            AgreementState::Agreed,
            TextCheckState::Match,
            EvidenceSource::Datasheet,
            None,
        );
    }
    (
        AgreementState::Differ,
        TextCheckState::TextConflict,
        EvidenceSource::Unverified,
        Some(format!(
            "dual-parser mismatch: pdfplumber={n1:?} hayro={n2:?}"
        )),
    )
}

struct RenderedCrop {
    rel_path: String,
    bbox_pt: [f64; 4],
    width_px: u32,
    height_px: u32,
}

pub fn validate_dpi(dpi: u32) -> Result<()> {
    ensure!(
        (MIN_DPI..=MAX_DPI).contains(&dpi),
        "dpi must be within {MIN_DPI}..={MAX_DPI}, got {dpi}"
    );
    Ok(())
}

pub fn compute_crop_geometry(
    page_w: f64,
    page_h: f64,
    bbox_pt: Option<[f64; 4]>,
    dpi: u32,
) -> Result<([f64; 4], u32, u32)> {
    validate_dpi(dpi)?;
    ensure!(
        page_w.is_finite() && page_h.is_finite() && page_w > 0.0 && page_h > 0.0,
        "invalid PDF page dimensions: {page_w}x{page_h}"
    );
    let rect = match bbox_pt {
        Some([x0, y0, x1, y1]) => {
            ensure!(
                x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite(),
                "bboxPt coordinates must be finite"
            );
            ensure!(
                x1 > x0 && y1 > y0,
                "bboxPt must have positive area (x1 > x0 and y1 > y0), got [{x0}, {y0}, {x1}, {y1}]"
            );
            ensure!(
                x0 >= -1.0 && y0 >= -1.0 && x1 <= page_w + 1.0 && y1 <= page_h + 1.0,
                "bboxPt [{x0}, {y0}, {x1}, {y1}] is outside page bounds [0, 0, {page_w}, {page_h}]"
            );
            [
                x0.clamp(0.0, page_w),
                y0.clamp(0.0, page_h),
                x1.clamp(0.0, page_w),
                y1.clamp(0.0, page_h),
            ]
        }
        None => [0.0, 0.0, page_w, page_h],
    };
    let scale = f64::from(dpi) / 72.0;
    let w_px = ((rect[2] - rect[0]) * scale).ceil() as u64;
    let h_px = ((rect[3] - rect[1]) * scale).ceil() as u64;
    ensure!(
        w_px >= 1 && h_px >= 1,
        "computed crop dimensions are zero: {w_px}x{h_px}"
    );
    ensure!(
        w_px <= u64::from(MAX_CROP_SIDE_PX) && h_px <= u64::from(MAX_CROP_SIDE_PX),
        "crop side exceeds {MAX_CROP_SIDE_PX} px limit: {w_px}x{h_px}"
    );
    let total_px = w_px.saturating_mul(h_px);
    ensure!(
        total_px <= MAX_CROP_PIXELS,
        "crop exceeds {MAX_CROP_PIXELS} total pixels limit: {w_px}x{h_px} ({total_px} px)"
    );
    Ok((
        [
            round2(rect[0]),
            round2(rect[1]),
            round2(rect[2]),
            round2(rect[3]),
        ],
        w_px as u32,
        h_px as u32,
    ))
}

fn render_crop_to_file<'a>(
    page: &'a hayro::hayro_syntax::page::Page<'a>,
    cache: &RenderCache<'a>,
    bbox_pt: Option<[f64; 4]>,
    dpi: u32,
    run_dir: &Path,
    rel_path: &str,
) -> Result<RenderedCrop> {
    let (page_w, page_h) = page.render_dimensions();
    let (rect, w_px, h_px) =
        compute_crop_geometry(f64::from(page_w), f64::from(page_h), bbox_pt, dpi)?;
    let scale = f64::from(dpi) / 72.0;

    let mut ctx = RenderContext::new(
        u16::try_from(w_px).context("crop width exceeds u16")?,
        u16::try_from(h_px).context("crop height exceeds u16")?,
    );
    let transform = Affine::scale(scale)
        * Affine::translate((-rect[0], -rect[1]))
        * page.initial_transform(true).to_kurbo();
    render_into(
        page,
        cache,
        &InterpreterSettings::default(),
        &RenderSettings::default(),
        &mut ctx,
        transform,
    );
    ctx.flush();

    let mut pixmap = Pixmap::new(ctx.width(), ctx.height());
    ctx.render_with(
        &mut pixmap,
        &mut Resources::default(),
        RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..Default::default()
        },
    );
    let png_bytes = pixmap
        .into_png()
        .map_err(|e| anyhow!("encode PNG crop {rel_path}: {e}"))?;
    let written = write_run_file(run_dir, rel_path, &png_bytes)?;
    Ok(RenderedCrop {
        rel_path: written,
        bbox_pt: rect,
        width_px: w_px,
        height_px: h_px,
    })
}

fn normalize_requested_pages(
    pages: &[usize],
    page_count: usize,
    max_pages: usize,
) -> Result<Vec<usize>> {
    ensure!(
        !pages.is_empty(),
        "pages array must contain at least 1 page"
    );
    let mut unique = BTreeSet::new();
    for &p in pages {
        ensure!(
            (1..=page_count).contains(&p),
            "requested page {p} out of bounds (1..={page_count})"
        );
        unique.insert(p);
    }
    ensure!(
        unique.len() <= max_pages,
        "requested {} pages, exceeding per-call limit of {max_pages}",
        unique.len()
    );
    Ok(unique.into_iter().collect())
}

fn detect_target_categories(text: &str) -> Vec<(String, Vec<String>)> {
    let lower = text.to_ascii_lowercase();
    let rules: [(&str, &[&str]); 5] = [
        (
            "absMax",
            &["absolute maximum", "abs max", "极限参数", "绝对最大"],
        ),
        (
            "electrical",
            &[
                "electrical characteristics",
                "recommended operating",
                "dc characteristics",
                "电气特性",
                "推荐工作条件",
            ],
        ),
        (
            "thermal",
            &[
                "thermal information",
                "thermal resistance",
                "rθja",
                "junction temperature",
                "热阻",
                "结温",
            ],
        ),
        (
            "pinout",
            &[
                "pin configuration",
                "pin functions",
                "pin description",
                "pin definitions",
                "管脚定义",
                "引脚定义",
            ],
        ),
        (
            "package",
            &[
                "package outline",
                "mechanical data",
                "package dimensions",
                "封装尺寸",
                "外形尺寸",
            ],
        ),
    ];

    let mut out = Vec::new();
    for (category, keywords) in rules {
        let matched: Vec<String> = keywords
            .iter()
            .filter(|kw| lower.contains(**kw))
            .map(|kw| (*kw).to_owned())
            .collect();
        if !matched.is_empty() {
            out.push((category.to_owned(), matched));
        }
    }
    out
}

fn compute_row_bbox(row: &[pdfplumber::Cell], table_bbox: &pdfplumber::BBox) -> [f64; 4] {
    let mut top = f64::INFINITY;
    let mut bottom = f64::NEG_INFINITY;
    for cell in row {
        top = top.min(cell.bbox.top);
        bottom = bottom.max(cell.bbox.bottom);
    }
    if !top.is_finite() || !bottom.is_finite() {
        return [
            round2(table_bbox.x0),
            round2(table_bbox.top),
            round2(table_bbox.x1),
            round2(table_bbox.bottom),
        ];
    }
    [
        round2(table_bbox.x0),
        round2(top),
        round2(table_bbox.x1),
        round2(bottom),
    ]
}

fn inflate_and_clamp(rect: [f64; 4], margin: f64, page_w: f64, page_h: f64) -> [f64; 4] {
    [
        (rect[0] - margin).clamp(0.0, page_w),
        (rect[1] - margin).clamp(0.0, page_h),
        (rect[2] + margin).clamp(0.0, page_w),
        (rect[3] + margin).clamp(0.0, page_h),
    ]
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_utf8(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_owned(), true)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
