//! Waveform parsing (`wrdata`), min-max bucket envelope downsampling, CSV output, and offline SVG rendering.

use anyhow::{Result, ensure};

#[derive(Debug, Clone)]
pub struct WaveformSeries {
    pub x_label: String,
    pub y_label: String,
    pub points: Vec<(f64, f64)>,
}

/// Parse `ngspice` `wrdata` whitespace-delimited columns `(col_x, col_y)` (0-based).
pub fn parse_wrdata(content: &str, col_x: usize, col_y: usize) -> Result<Vec<(f64, f64)>> {
    let mut pts = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('*') || trimmed.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        if cols.len() <= col_x.max(col_y) {
            continue;
        }
        if let (Ok(x), Ok(y)) = (cols[col_x].parse::<f64>(), cols[col_y].parse::<f64>())
            && x.is_finite()
            && y.is_finite()
        {
            pts.push((x, y));
        }
    }
    Ok(pts)
}

/// Min-max envelope downsampling to `<= max_points` while strictly preserving first/last points
/// and exact peak/valley extrema (critical for Buck ripple peaks and load-step undershoot).
pub fn downsample_min_max(points: &[(f64, f64)], max_points: usize) -> Vec<(f64, f64)> {
    let max_points = max_points.max(4);
    if points.len() <= max_points {
        return points.to_vec();
    }
    let interior = &points[1..points.len() - 1];
    let buckets = (max_points - 2) / 2;
    if buckets == 0 {
        return vec![points[0], points[points.len() - 1]];
    }

    let mut out = Vec::with_capacity(max_points);
    out.push(points[0]);

    let n = interior.len();
    for b in 0..buckets {
        let start = ((b as u128 * n as u128) / buckets as u128) as usize;
        let end = ((((b + 1) as u128 * n as u128) / buckets as u128) as usize)
            .max(start + 1)
            .min(n);
        if start >= end {
            continue;
        }
        let mut min_idx = start;
        let mut max_idx = start;
        for (offset, &(_, y)) in interior[start..end].iter().enumerate() {
            let idx = start + offset;
            if y < interior[min_idx].1 {
                min_idx = idx;
            }
            if y > interior[max_idx].1 {
                max_idx = idx;
            }
        }
        if min_idx == max_idx {
            out.push(interior[min_idx]);
        } else if min_idx < max_idx {
            out.push(interior[min_idx]);
            out.push(interior[max_idx]);
        } else {
            out.push(interior[max_idx]);
            out.push(interior[min_idx]);
        }
    }

    out.push(points[points.len() - 1]);
    out
}

pub fn write_csv(x_header: &str, y_header: &str, points: &[(f64, f64)]) -> String {
    let mut out = String::with_capacity(points.len() * 28 + 32);
    out.push_str(x_header);
    out.push(',');
    out.push_str(y_header);
    out.push('\n');
    for &(x, y) in points {
        out.push_str(&format!("{x:.9e},{y:.9e}\n"));
    }
    out
}

/// Render a clean, self-contained offline SVG plot (zero external fonts or scripts).
pub fn render_svg(title: &str, series: &WaveformSeries, log_x: bool) -> Result<String> {
    ensure!(!series.points.is_empty(), "cannot render empty waveform");
    let width = 800.0_f64;
    let height = 420.0_f64;
    let pad_l = 78.0_f64;
    let pad_r = 28.0_f64;
    let pad_t = 44.0_f64;
    let pad_b = 54.0_f64;
    let plot_w = width - pad_l - pad_r;
    let plot_h = height - pad_t - pad_b;

    let mapped: Vec<(f64, f64, f64)> = series
        .points
        .iter()
        .filter_map(|&(x, y)| {
            let mx = if log_x {
                if x <= 0.0 {
                    return None;
                }
                x.log10()
            } else {
                x
            };
            if mx.is_finite() && y.is_finite() {
                Some((mx, y, x))
            } else {
                None
            }
        })
        .collect();
    ensure!(!mapped.is_empty(), "no finite points to render in SVG");

    let (mut min_x, mut max_x) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut min_y, mut max_y) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut raw_x_min, mut raw_x_max) = (f64::INFINITY, f64::NEG_INFINITY);
    for &(x, y, raw_x) in &mapped {
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
        raw_x_min = raw_x_min.min(raw_x);
        raw_x_max = raw_x_max.max(raw_x);
    }
    let dx = (max_x - min_x).abs().max(1e-12);
    let dy = (max_y - min_y).abs().max(1e-12);
    let y_margin = dy * 0.08;
    let y_lo = min_y - y_margin;
    let y_hi = max_y + y_margin;
    let y_span = (y_hi - y_lo).max(1e-12);

    let mut poly = String::with_capacity(mapped.len() * 14);
    for (i, &(x, y, _)) in mapped.iter().enumerate() {
        let px = pad_l + ((x - min_x) / dx) * plot_w;
        let py = pad_t + (1.0 - (y - y_lo) / y_span) * plot_h;
        if i > 0 {
            poly.push(' ');
        }
        poly.push_str(&format!("{px:.1},{py:.1}"));
    }

    let esc_title = escape_xml(title);
    let esc_x = escape_xml(&series.x_label);
    let esc_y = escape_xml(&series.y_label);
    let min_y_s = fmt_compact(min_y);
    let max_y_s = fmt_compact(max_y);
    let x_min_s = fmt_compact(raw_x_min);
    let x_max_s = fmt_compact(raw_x_max);

    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">
  <rect width="100%" height="100%" fill="#111317"/>
  <text x="{pad_l}" y="26" fill="#e6edf3" font-family="monospace" font-size="14" font-weight="bold">{esc_title}</text>
  <rect x="{pad_l}" y="{pad_t}" width="{plot_w}" height="{plot_h}" fill="#181c22" stroke="#30363d" stroke-width="1"/>
  <polyline fill="none" stroke="#d4af37" stroke-width="1.6" points="{poly}"/>
  <text x="{pad_l}" y="{}" fill="#8b949e" font-family="monospace" font-size="11">min={min_y_s} max={max_y_s} ({esc_y})</text>
  <text x="{}" y="{}" fill="#8b949e" font-family="monospace" font-size="11" text-anchor="end">{esc_x}: [{x_min_s}, {x_max_s}]</text>
</svg>
"##,
        height - 16.0,
        width - pad_r,
        height - 16.0,
    ))
}

fn fmt_compact(v: f64) -> String {
    let a = v.abs();
    if a == 0.0 {
        "0".to_owned()
    } else if !(1e-3..1e5).contains(&a) {
        format!("{v:.3e}")
    } else {
        format!("{v:.4}")
    }
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
