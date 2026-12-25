//! Physical value normalization, collapsed model-ID extraction, and test-condition comparison
//! for the local experience library (#533).
//!
//! Canonical value tokens use pure lowercase ASCII alphanumerics (`qv<dim>[n]<4-digit>ep/em<exp>`)
//! with no underscores or punctuation so SQLite FTS5's default `unicode61` tokenizer never splits
//! them.

use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Dimension {
    Resistance,
    Capacitance,
    Inductance,
    Voltage,
    Current,
    Frequency,
    Temperature,
    Power,
}

#[derive(Debug, Clone)]
pub(crate) struct ExtractedValue {
    pub(crate) dim: Dimension,
    pub(crate) si: f64,
    pub(crate) token: String,
    pub(crate) start: usize,
    pub(crate) end: usize,
    /// Both ends of the range it was written in (`-40~85 ℃`); temperatures only.
    pub(crate) range: Option<(f64, f64)>,
}

impl ExtractedValue {
    fn new(dim: Dimension, si: f64, start: usize, end: usize) -> Self {
        Self {
            dim,
            si,
            token: canonical_token(dim, si),
            start,
            end,
            range: None,
        }
    }
}

pub(crate) fn canonical_token(dim: Dimension, si: f64) -> String {
    let prefix = match dim {
        Dimension::Resistance => "res",
        Dimension::Capacitance => "cap",
        Dimension::Inductance => "ind",
        Dimension::Voltage => "v",
        Dimension::Current => "a",
        Dimension::Frequency => "hz",
        Dimension::Temperature => "temp",
        Dimension::Power => "w",
    };
    if !si.is_finite() || si == 0.0 {
        return format!("qv{prefix}0");
    }
    let sign = if si < 0.0 { "n" } else { "" };
    let abs = si.abs();
    let mut exp = abs.log10().floor() as i32;
    let mut mantissa = (abs / 10f64.powi(exp) * 1000.0).round() as i64;
    if mantissa >= 10_000 {
        mantissa = 1_000;
        exp += 1;
    } else if mantissa < 1_000 {
        mantissa = 1_000;
    }
    if exp >= 0 {
        format!("qv{prefix}{sign}{mantissa:04}ep{exp}")
    } else {
        format!("qv{prefix}{sign}{mantissa:04}em{}", -exp)
    }
}

fn is_left_boundary(text: &str, idx: usize) -> bool {
    let Some(prev) = text[..idx].chars().next_back() else {
        return true;
    };
    !prev.is_ascii_alphanumeric() && prev != '.' && prev != '_'
}

fn is_right_boundary(text: &str, idx: usize) -> bool {
    let mut rest = text[idx..].chars();
    match rest.next() {
        None => true,
        // "at 3.3V." ends a sentence; "3V3.1" goes on.
        Some('.') => !rest.next().is_some_and(|c| c.is_ascii_alphanumeric()),
        Some(next) => !next.is_ascii_alphanumeric() && next != '_',
    }
}

fn line_slice(text: &str, start: usize, end: usize) -> (&str, usize) {
    let line_start = text[..start].rfind('\n').map_or(0, |p| p + 1);
    let line_end = text[end..].find('\n').map_or(text.len(), |p| end + p);
    (&text[line_start..line_end], start - line_start)
}

fn nearest_keyword_dist(line: &str, pos: usize, keywords: &[&str]) -> Option<usize> {
    let lower = line.to_lowercase();
    let mut best: Option<usize> = None;
    for kw in keywords {
        for (idx, _) in lower.match_indices(kw) {
            // Check ASCII word boundaries for pure-ASCII short keywords like "cap", "rc", "cl".
            if kw.is_ascii() {
                let before_ok = idx == 0
                    || !lower[..idx]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_ascii_alphanumeric());
                let after = idx + kw.len();
                let after_ok = after == lower.len()
                    || !lower[after..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphanumeric());
                if !before_ok || !after_ok {
                    continue;
                }
            }
            let dist = idx.abs_diff(pos);
            best = Some(best.map_or(dist, |b| b.min(dist)));
        }
    }
    best
}

const CAP_KEYWORDS: &[&str] = &[
    "电容",
    "去耦",
    "退耦",
    "旁路",
    "滤波",
    "储能",
    "mlcc",
    "pf",
    "nf",
    "uf",
    "µf",
    "μf",
    "cap",
    "capacitor",
    "decoupling",
];

const CRYSTAL_CAP_KEYWORDS: &[&str] = &[
    "电容",
    "去耦",
    "退耦",
    "旁路",
    "滤波",
    "储能",
    "mlcc",
    "pf",
    "nf",
    "uf",
    "µf",
    "μf",
    "cap",
    "capacitor",
    "decoupling",
    "晶振",
    "匹配",
    "负载",
    "crystal",
    "xtal",
];

const INDUCTOR_KEYWORDS: &[&str] = &["电感", "inductor", "choke", "µh", "μh", "uh", "nh"];

const RESISTOR_KEYWORDS: &[&str] = &[
    "电阻", "上拉", "下拉", "采样", "分压", "限流", "终端", "偏置", "阻值", "prog", "resistor",
    "pullup", "pulldown", "ohm", "ω", "Ω",
];

const FREQ_KEYWORDS: &[&str] = &[
    "晶振", "时钟", "clk", "rtc", "rc", "pwm", "spi", "i2c", "hz", "crystal", "xtal", "osc",
];

fn has_cap_context(line: &str, pos: usize) -> bool {
    nearest_keyword_dist(line, pos, CAP_KEYWORDS).is_some()
}

fn has_crystal_cap_context(line: &str, pos: usize) -> bool {
    nearest_keyword_dist(line, pos, CRYSTAL_CAP_KEYWORDS).is_some()
}

fn has_freq_context(line: &str, pos: usize) -> bool {
    nearest_keyword_dist(line, pos, FREQ_KEYWORDS).is_some()
}

fn prefers_inductor(line: &str, pos: usize, other_keywords: &[&str]) -> bool {
    let Some(ind_dist) = nearest_keyword_dist(line, pos, INDUCTOR_KEYWORDS) else {
        return false;
    };
    match nearest_keyword_dist(line, pos, other_keywords) {
        Some(other_dist) => ind_dist < other_dist,
        None => true,
    }
}

fn match_unit_prefix(
    rest: &str,
    table: &[(&str, Dimension, f64)],
) -> Option<(usize, Dimension, f64)> {
    for &(unit, dim, scale) in table {
        if rest.starts_with(unit) && is_right_boundary(rest, unit.len()) {
            return Some((unit.len(), dim, scale));
        }
    }
    None
}

// Ordered longest-first within each prefix; case-sensitive on M (mega) vs m (milli).
const EXPLICIT_UNITS: &[(&str, Dimension, f64)] = &[
    // Temperature
    ("℃", Dimension::Temperature, 1.0),
    ("°C", Dimension::Temperature, 1.0),
    ("°c", Dimension::Temperature, 1.0),
    ("ºC", Dimension::Temperature, 1.0),
    ("degC", Dimension::Temperature, 1.0),
    ("deg C", Dimension::Temperature, 1.0),
    // Resistance (M=mega, m=milli)
    ("mohms", Dimension::Resistance, 1e-3),
    ("mohm", Dimension::Resistance, 1e-3),
    ("mΩ", Dimension::Resistance, 1e-3),
    ("mΩ", Dimension::Resistance, 1e-3),
    ("Mohms", Dimension::Resistance, 1e6),
    ("Mohm", Dimension::Resistance, 1e6),
    ("MΩ", Dimension::Resistance, 1e6),
    ("MΩ", Dimension::Resistance, 1e6),
    ("GΩ", Dimension::Resistance, 1e9),
    ("GΩ", Dimension::Resistance, 1e9),
    ("kohms", Dimension::Resistance, 1e3),
    ("kohm", Dimension::Resistance, 1e3),
    ("kΩ", Dimension::Resistance, 1e3),
    ("KΩ", Dimension::Resistance, 1e3),
    ("kΩ", Dimension::Resistance, 1e3),
    ("KΩ", Dimension::Resistance, 1e3),
    ("kOhm", Dimension::Resistance, 1e3),
    ("KOhm", Dimension::Resistance, 1e3),
    ("Kohm", Dimension::Resistance, 1e3),
    ("KOHM", Dimension::Resistance, 1e3),
    ("mOhm", Dimension::Resistance, 1e-3),
    ("MOhm", Dimension::Resistance, 1e6),
    ("MOHM", Dimension::Resistance, 1e6),
    ("Ohms", Dimension::Resistance, 1.0),
    ("Ohm", Dimension::Resistance, 1.0),
    ("OHM", Dimension::Resistance, 1.0),
    ("ohms", Dimension::Resistance, 1.0),
    ("ohm", Dimension::Resistance, 1.0),
    ("Ω", Dimension::Resistance, 1.0),
    ("Ω", Dimension::Resistance, 1.0),
    ("欧姆", Dimension::Resistance, 1.0),
    ("欧", Dimension::Resistance, 1.0),
    // Capacitance
    ("pF", Dimension::Capacitance, 1e-12),
    ("pf", Dimension::Capacitance, 1e-12),
    ("PF", Dimension::Capacitance, 1e-12),
    ("nF", Dimension::Capacitance, 1e-9),
    ("nf", Dimension::Capacitance, 1e-9),
    ("NF", Dimension::Capacitance, 1e-9),
    ("µF", Dimension::Capacitance, 1e-6),
    ("μF", Dimension::Capacitance, 1e-6),
    ("uF", Dimension::Capacitance, 1e-6),
    ("uf", Dimension::Capacitance, 1e-6),
    ("UF", Dimension::Capacitance, 1e-6),
    ("mF", Dimension::Capacitance, 1e-3),
    ("mf", Dimension::Capacitance, 1e-3),
    // Inductance
    ("nH", Dimension::Inductance, 1e-9),
    ("nh", Dimension::Inductance, 1e-9),
    ("NH", Dimension::Inductance, 1e-9),
    ("µH", Dimension::Inductance, 1e-6),
    ("μH", Dimension::Inductance, 1e-6),
    ("uH", Dimension::Inductance, 1e-6),
    ("uh", Dimension::Inductance, 1e-6),
    ("UH", Dimension::Inductance, 1e-6),
    ("mH", Dimension::Inductance, 1e-3),
    ("mh", Dimension::Inductance, 1e-3),
    // Frequency (M=mega, m=milli)
    ("GHz", Dimension::Frequency, 1e9),
    ("Ghz", Dimension::Frequency, 1e9),
    ("ghz", Dimension::Frequency, 1e9),
    ("MHz", Dimension::Frequency, 1e6),
    ("Mhz", Dimension::Frequency, 1e6),
    ("kHz", Dimension::Frequency, 1e3),
    ("KHz", Dimension::Frequency, 1e3),
    ("khz", Dimension::Frequency, 1e3),
    // Nobody means millihertz in all-lowercase or all-uppercase.
    ("GHZ", Dimension::Frequency, 1e9),
    ("MHZ", Dimension::Frequency, 1e6),
    ("mhz", Dimension::Frequency, 1e6),
    ("KHZ", Dimension::Frequency, 1e3),
    ("Khz", Dimension::Frequency, 1e3),
    ("mHz", Dimension::Frequency, 1e-3),
    ("Hz", Dimension::Frequency, 1.0),
    ("hz", Dimension::Frequency, 1.0),
    ("HZ", Dimension::Frequency, 1.0),
    // Voltage (M=mega, m=milli)
    ("mVpp", Dimension::Voltage, 1e-3),
    ("mvpp", Dimension::Voltage, 1e-3),
    ("mV", Dimension::Voltage, 1e-3),
    ("mv", Dimension::Voltage, 1e-3),
    ("µV", Dimension::Voltage, 1e-6),
    ("μV", Dimension::Voltage, 1e-6),
    ("uV", Dimension::Voltage, 1e-6),
    ("uv", Dimension::Voltage, 1e-6),
    ("kV", Dimension::Voltage, 1e3),
    ("KV", Dimension::Voltage, 1e3),
    ("MV", Dimension::Voltage, 1e6),
    ("Vout", Dimension::Voltage, 1.0),
    ("VOUT", Dimension::Voltage, 1.0),
    ("Vin", Dimension::Voltage, 1.0),
    ("VIN", Dimension::Voltage, 1.0),
    ("Vpp", Dimension::Voltage, 1.0),
    ("Vrms", Dimension::Voltage, 1.0),
    ("Vdc", Dimension::Voltage, 1.0),
    ("VDC", Dimension::Voltage, 1.0),
    ("Vac", Dimension::Voltage, 1.0),
    ("VAC", Dimension::Voltage, 1.0),
    ("V", Dimension::Voltage, 1.0),
    ("v", Dimension::Voltage, 1.0),
    // Current (m=milli; right boundary rejects mAh)
    ("mA", Dimension::Current, 1e-3),
    ("ma", Dimension::Current, 1e-3),
    ("MA", Dimension::Current, 1e-3),
    ("UA", Dimension::Current, 1e-6),
    ("µA", Dimension::Current, 1e-6),
    ("μA", Dimension::Current, 1e-6),
    ("uA", Dimension::Current, 1e-6),
    ("ua", Dimension::Current, 1e-6),
    ("nA", Dimension::Current, 1e-9),
    ("na", Dimension::Current, 1e-9),
    ("kA", Dimension::Current, 1e3),
    ("KA", Dimension::Current, 1e3),
    ("App", Dimension::Current, 1.0),
    ("A", Dimension::Current, 1.0),
    // Power
    ("MW", Dimension::Power, 1e6),
    ("kW", Dimension::Power, 1e3),
    ("KW", Dimension::Power, 1e3),
    ("mW", Dimension::Power, 1e-3),
    ("W", Dimension::Power, 1.0),
];

const TEMP_UNITS: &[(&str, Dimension, f64)] = &[
    ("℃", Dimension::Temperature, 1.0),
    ("°C", Dimension::Temperature, 1.0),
    ("°c", Dimension::Temperature, 1.0),
    ("ºC", Dimension::Temperature, 1.0),
    ("degC", Dimension::Temperature, 1.0),
    ("deg C", Dimension::Temperature, 1.0),
];

fn followed_by_excluded_unit(rest: &str) -> bool {
    let trimmed = rest.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() {
        return false;
    }
    let first = trimmed.chars().next().unwrap();
    if matches!(
        first,
        '%' | '次'
            | '台'
            | '个'
            | '颗'
            | '根'
            | '年'
            | '天'
            | '月'
            | '周'
            | '针'
            | '脚'
            | '路'
            | '线'
    ) {
        return true;
    }
    let word_len = trimmed
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(trimmed.len());
    if word_len == 0 {
        return false;
    }
    let word = &trimmed[..word_len];
    matches!(
        word.to_ascii_lowercase().as_str(),
        "mah"
            | "v"
            | "a"
            | "hz"
            | "f"
            | "h"
            | "w"
            | "k"
            | "ms"
            | "ns"
            | "us"
            | "s"
            | "cm"
            | "mm"
            | "m"
            | "dbm"
            | "ppm"
            | "kbps"
            | "mbps"
            | "sps"
            | "lsb"
            | "mil"
            | "b"
            | "kb"
            | "mb"
            | "gb"
            | "bit"
    )
}

fn scan_digits(s: &str) -> usize {
    s.bytes().take_while(|b| b.is_ascii_digit()).count()
}

fn scan_number(s: &str) -> Option<(usize, bool)> {
    let int_len = scan_digits(s);
    if int_len == 0 {
        return None;
    }
    let after_int = &s[int_len..];
    if let Some(after_dot) = after_int.strip_prefix('.') {
        let frac_len = scan_digits(after_dot);
        if frac_len > 0 {
            return Some((int_len + 1 + frac_len, true));
        }
    }
    Some((int_len, false))
}

/// The number that ends `text`, with where it starts; a minus sign counts when nothing is glued to it.
fn trailing_number(text: &str) -> Option<(f64, usize)> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let number: f64 = text[digits.len()..].parse().ok()?;
    let unsigned = digits.trim_end_matches(['-', '−']);
    if digits.len() > unsigned.len() && is_left_boundary(digits, unsigned.len()) {
        return Some((-number, unsigned.len()));
    }
    is_left_boundary(text, digits.len()).then_some((number, digits.len()))
}

/// For the `4` of `1/4W`: the numerator and where it starts.
fn fraction_start(text: &str, denominator: usize) -> Option<(f64, usize)> {
    trailing_number(text[..denominator].strip_suffix('/')?)
}

/// Add a temperature, tying it to the lower end when it closes a range. In `-40~85 ℃` the lower
/// end carries no unit of its own.
fn push_temperature(text: &str, out: &mut Vec<ExtractedValue>, mut high: ExtractedValue) {
    const SEPARATORS: &[&str] = &["~", "～", "-", "–", "—", "至", "到", "to", "..."];
    let before = text[..high.start].trim_end_matches('+').trim_end();
    if let Some(head) = SEPARATORS.iter().find_map(|sep| before.strip_suffix(sep)) {
        let head = head.trim_end();
        match out.last_mut() {
            Some(low) if low.dim == Dimension::Temperature && low.end == head.len() => {
                high.range = Some((low.si.min(high.si), low.si.max(high.si)));
                low.range = high.range;
            }
            last => {
                let from = last.map_or(0, |v| v.end);
                if let Some((si, start)) = trailing_number(head)
                    && start >= from
                {
                    let mut low =
                        ExtractedValue::new(Dimension::Temperature, si, start, head.len());
                    high.range = Some((si.min(high.si), si.max(high.si)));
                    low.range = high.range;
                    out.push(low);
                }
            }
        }
    }
    out.push(high);
}

/// Scan free text (mixed Chinese/English) and extract physical values with canonical tokens.
pub(crate) fn extract_values(text: &str) -> Vec<ExtractedValue> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < text.len() {
        let ch = text[i..].chars().next().unwrap();
        let next_i = i + ch.len_utf8();

        if !is_left_boundary(text, i) {
            i = next_i;
            continue;
        }

        // Negative temperature, e.g. `-30 °C` or `-40℃`
        if matches!(ch, '-' | '−') && bytes.get(next_i).is_some_and(u8::is_ascii_digit) {
            if let Some((num_len, _)) = scan_number(&text[next_i..]) {
                let num_end = next_i + num_len;
                let unit_start = num_end
                    + text[num_end..]
                        .bytes()
                        .take_while(|b| *b == b' ' || *b == b'\t')
                        .count();
                if let Some((u_len, dim, scale)) =
                    match_unit_prefix(&text[unit_start..], TEMP_UNITS)
                    && let Ok(val) = text[next_i..num_end].parse::<f64>()
                {
                    let si = -val * scale;
                    let end = unit_start + u_len;
                    push_temperature(text, &mut out, ExtractedValue::new(dim, si, i, end));
                    i = end;
                    continue;
                }
            }
            i = next_i;
            continue;
        }

        // Leading-R SMD resistor marking, e.g. `R100` (0.1 Ω), `R050` (0.05 Ω). With two digits it is
        // more often a designator, so `R22` (0.22 Ω) needs a word like 采样 next to it.
        if ch == 'R' {
            let digits_len = scan_digits(&text[i + 1..]);
            let end = i + 1 + digits_len;
            let is_marking = match digits_len {
                2 => {
                    let (line, pos) = line_slice(text, i, end);
                    nearest_keyword_dist(line, pos, RESISTOR_KEYWORDS).is_some()
                }
                3 => true,
                _ => false,
            };
            if is_marking && is_right_boundary(text, end) {
                let frac = &text[i + 1..i + 1 + digits_len];
                if let Ok(val) = format!("0.{frac}").parse::<f64>() {
                    out.push(ExtractedValue::new(Dimension::Resistance, val, i, end));
                    i = end;
                    continue;
                }
            }
            i = next_i;
            continue;
        }

        if !ch.is_ascii_digit() {
            i = next_i;
            continue;
        }

        // 1. Try RKM notation: `<digits><letter><digits>`, e.g. `4k7`, `0R1`, `3V3`, `2u2`, `1K2`
        let int_len = scan_digits(&text[i..]);
        let after_int_idx = i + int_len;
        if after_int_idx < text.len() {
            let rkm_ch = text[after_int_idx..].chars().next().unwrap();
            let after_rkm_idx = after_int_idx + rkm_ch.len_utf8();
            let frac_len = scan_digits(&text[after_rkm_idx..]);
            let rkm_end = after_rkm_idx + frac_len;
            if (1..=3).contains(&frac_len)
                && matches!(
                    rkm_ch,
                    'r' | 'R'
                        | 'k'
                        | 'K'
                        | 'M'
                        | 'v'
                        | 'V'
                        | 'p'
                        | 'P'
                        | 'n'
                        | 'N'
                        | 'u'
                        | 'U'
                        | 'µ'
                        | 'μ'
                )
                // 4N35, 6N137 and 7N60 are part numbers; capacitances have one digit there (4n7).
                && !(matches!(rkm_ch, 'n' | 'N') && frac_len > 1)
                && is_right_boundary(text, rkm_end)
                && let Ok(val) = format!(
                    "{}.{}",
                    &text[i..after_int_idx],
                    &text[after_rkm_idx..rkm_end]
                )
                .parse::<f64>()
            {
                let (line, pos) = line_slice(text, i, rkm_end);
                let (dim, si) = match rkm_ch {
                    'r' | 'R' => {
                        if prefers_inductor(line, pos, RESISTOR_KEYWORDS) {
                            (Dimension::Inductance, val * 1e-6)
                        } else {
                            (Dimension::Resistance, val)
                        }
                    }
                    'k' | 'K' => (Dimension::Resistance, val * 1e3),
                    'M' => {
                        if nearest_keyword_dist(line, pos, FREQ_KEYWORDS).is_some_and(|fd| {
                            nearest_keyword_dist(line, pos, RESISTOR_KEYWORDS)
                                .is_none_or(|rd| fd < rd)
                        }) {
                            (Dimension::Frequency, val * 1e6)
                        } else {
                            (Dimension::Resistance, val * 1e6)
                        }
                    }
                    'v' | 'V' => (Dimension::Voltage, val),
                    'p' | 'P' => (Dimension::Capacitance, val * 1e-12),
                    'n' | 'N' => (Dimension::Capacitance, val * 1e-9),
                    'u' | 'U' | 'µ' | 'μ' => {
                        if prefers_inductor(line, pos, CAP_KEYWORDS) {
                            (Dimension::Inductance, val * 1e-6)
                        } else {
                            (Dimension::Capacitance, val * 1e-6)
                        }
                    }
                    _ => unreachable!(),
                };
                out.push(ExtractedValue::new(dim, si, i, rkm_end));
                i = rkm_end;
                continue;
            }
        }

        // 2. Number + explicit or shorthand unit
        let Some((num_len, is_decimal)) = scan_number(&text[i..]) else {
            i = next_i;
            continue;
        };
        let num_end = i + num_len;
        let Ok(val) = text[i..num_end].parse::<f64>() else {
            i = num_end;
            continue;
        };
        let spaces = text[num_end..]
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        let unit_start = num_end + spaces;
        let had_space = spaces > 0;

        if let Some((u_len, dim, scale)) = match_unit_prefix(&text[unit_start..], EXPLICIT_UNITS) {
            let end = unit_start + u_len;
            // `1/4W` is a quarter of a watt.
            let (val, start) = match fraction_start(text, i) {
                Some((numerator, start)) if dim == Dimension::Power && val > 0.0 => {
                    (numerator / val, start)
                }
                _ => (val, i),
            };
            let value = ExtractedValue::new(dim, val * scale, start, end);
            if dim == Dimension::Temperature {
                push_temperature(text, &mut out, value);
            } else {
                out.push(value);
            }
            i = end;
            continue;
        }

        // Attached shorthand units (no whitespace before the unit letter)
        if !had_space && num_end < text.len() {
            let u_ch = text[num_end..].chars().next().unwrap();
            let u_end = num_end + u_ch.len_utf8();
            if is_right_boundary(text, u_end) {
                let (line, pos) = line_slice(text, i, u_end);
                let preceded_by_temp_rise = text[..i].trim_end().ends_with("温升");
                let matched = match u_ch {
                    'k' | 'K' if !preceded_by_temp_rise => Some((Dimension::Resistance, val * 1e3)),
                    'R' => Some((Dimension::Resistance, val)),
                    'a' => Some((Dimension::Current, val)),
                    'p' | 'P' if has_crystal_cap_context(line, pos) => {
                        Some((Dimension::Capacitance, val * 1e-12))
                    }
                    'M' if has_freq_context(line, pos) => Some((Dimension::Frequency, val * 1e6)),
                    'M' if nearest_keyword_dist(line, pos, RESISTOR_KEYWORDS).is_some() => {
                        Some((Dimension::Resistance, val * 1e6))
                    }
                    'n' | 'u' | 'µ' | 'μ' => {
                        let scale = if u_ch == 'n' { 1e-9 } else { 1e-6 };
                        if prefers_inductor(line, pos, CAP_KEYWORDS) {
                            Some((Dimension::Inductance, val * scale))
                        } else if has_cap_context(line, pos) {
                            Some((Dimension::Capacitance, val * scale))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some((dim, si)) = matched {
                    out.push(ExtractedValue::new(dim, si, i, u_end));
                    i = u_end;
                    continue;
                }
            }
        }

        // 3. Context-gated bare integers: `32768` (RTC crystal) and 3-digit EIA capacitor code (`104`, `105`, ...)
        if !is_decimal && is_right_boundary(text, num_end) {
            let num_str = &text[i..num_end];
            let (line, pos) = line_slice(text, i, num_end);
            if num_str == "32768" && has_freq_context(line, pos) {
                out.push(ExtractedValue::new(
                    Dimension::Frequency,
                    32_768.0,
                    i,
                    num_end,
                ));
                i = num_end;
                continue;
            }
            if num_str.len() == 3
                && !followed_by_excluded_unit(&text[num_end..])
                && has_cap_context(line, pos)
            {
                let b = num_str.as_bytes();
                if (b'1'..=b'9').contains(&b[0]) && (b'0'..=b'6').contains(&b[2]) {
                    let sig = ((b[0] - b'0') * 10 + (b[1] - b'0')) as f64;
                    let mult = 10f64.powi((b[2] - b'0') as i32);
                    let farads = sig * mult * 1e-12;
                    out.push(ExtractedValue::new(
                        Dimension::Capacitance,
                        farads,
                        i,
                        num_end,
                    ));
                    i = num_end;
                    continue;
                }
            }
        }

        i = num_end;
    }

    out
}

/// Extract hyphen/dot-collapsed model-like identifiers (e.g. `TP-4056` -> `tp4056`,
/// `max-3485` -> `max3485`, `SMBJ5.0A` -> `smbj50a`).
pub(crate) fn extract_collapsed_ids(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if !bytes[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        let mut has_sep = false;
        let mut first_seg_end = None;
        while i < bytes.len() {
            if bytes[i].is_ascii_alphanumeric() {
                i += 1;
            } else if (bytes[i] == b'-' || bytes[i] == b'.')
                && i + 1 < bytes.len()
                && bytes[i + 1].is_ascii_alphanumeric()
            {
                if first_seg_end.is_none() {
                    first_seg_end = Some(i);
                }
                if bytes[i] == b'.' {
                    // Only collapse dots when a letter already appeared (e.g. `SMBJ5.0A`),
                    // never decimal numbers like `3.3V` or `4.7k`.
                    if !bytes[start..i].iter().any(|b| b.is_ascii_alphabetic()) {
                        break;
                    }
                }
                has_sep = true;
                i += 1;
            } else {
                break;
            }
        }
        if !has_sep {
            continue;
        }
        let raw = &text[start..i];
        let collapsed: String = raw
            .bytes()
            .filter(|b| b.is_ascii_alphanumeric())
            .map(|b| (b as char).to_ascii_lowercase())
            .collect();
        let has_alpha = collapsed.bytes().any(|b| b.is_ascii_alphabetic());
        let has_digit = collapsed.bytes().any(|b| b.is_ascii_digit());
        if collapsed.len() >= 4 && has_alpha && has_digit && seen.insert(collapsed.clone()) {
            out.push(collapsed);
        }
    }
    out
}

/// Normalize an MPN to a compact lowercase alphanumeric key for exact/prefix comparison.
pub(crate) fn normalize_mpn(mpn: &str) -> String {
    mpn.bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| (b as char).to_ascii_lowercase())
        .collect()
}

/// Extract model-like tokens from a query (excluding spans already recognized as physical values).
pub(crate) fn extract_model_tokens(query: &str, value_spans: &[(usize, usize)]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for id in extract_collapsed_ids(query) {
        if seen.insert(id.clone()) {
            out.push(id);
        }
    }

    let bytes = query.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphanumeric() {
            i += 1;
        }
        let overlaps_value = value_spans.iter().any(|&(vs, ve)| start < ve && i > vs);
        if overlaps_value {
            continue;
        }
        let token = query[start..i].to_ascii_lowercase();
        let has_alpha = token.bytes().any(|b| b.is_ascii_alphabetic());
        let has_digit = token.bytes().any(|b| b.is_ascii_digit());
        if token.len() >= 4 && has_alpha && has_digit && seen.insert(token.clone()) {
            out.push(token);
        }
    }
    out
}

fn format_num(v: f64) -> String {
    let rounded = (v * 1000.0).round() / 1000.0;
    if (rounded - rounded.round()).abs() < 1e-6 {
        format!("{}", rounded.round() as i64)
    } else {
        let s = format!("{rounded:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

pub(crate) fn format_value(dim: Dimension, si: f64) -> String {
    match dim {
        Dimension::Current => {
            let abs = si.abs();
            if abs == 0.0 {
                "0 mA".into()
            } else if abs >= 1e3 {
                format!("{} kA", format_num(si / 1e3))
            } else if abs >= 1.0 {
                format!("{} A", format_num(si))
            } else if abs >= 1e-3 {
                format!("{} mA", format_num(si * 1e3))
            } else if abs >= 1e-6 {
                format!("{} µA", format_num(si * 1e6))
            } else {
                format!("{} nA", format_num(si * 1e9))
            }
        }
        Dimension::Voltage => {
            let abs = si.abs();
            if abs >= 1e3 {
                format!("{} kV", format_num(si / 1e3))
            } else if abs >= 1.0 || abs == 0.0 {
                format!("{} V", format_num(si))
            } else if abs >= 1e-3 {
                format!("{} mV", format_num(si * 1e3))
            } else {
                format!("{} µV", format_num(si * 1e6))
            }
        }
        Dimension::Frequency => {
            let abs = si.abs();
            if abs >= 1e9 {
                format!("{} GHz", format_num(si / 1e9))
            } else if abs >= 1e6 {
                format!("{} MHz", format_num(si / 1e6))
            } else if abs >= 1e3 {
                format!("{} kHz", format_num(si / 1e3))
            } else if abs >= 1.0 || abs == 0.0 {
                format!("{} Hz", format_num(si))
            } else {
                format!("{} mHz", format_num(si * 1e3))
            }
        }
        Dimension::Temperature => format!("{} °C", format_num(si)),
        Dimension::Resistance => {
            let abs = si.abs();
            if abs >= 1e6 {
                format!("{} MΩ", format_num(si / 1e6))
            } else if abs >= 1e3 {
                format!("{} kΩ", format_num(si / 1e3))
            } else if abs >= 1.0 || abs == 0.0 {
                format!("{} Ω", format_num(si))
            } else {
                format!("{} mΩ", format_num(si * 1e3))
            }
        }
        Dimension::Capacitance => {
            let abs = si.abs();
            if abs >= 1e-3 {
                format!("{} mF", format_num(si * 1e3))
            } else if abs >= 1e-6 {
                format!("{} µF", format_num(si * 1e6))
            } else if abs >= 1e-9 {
                format!("{} nF", format_num(si * 1e9))
            } else {
                format!("{} pF", format_num(si * 1e12))
            }
        }
        Dimension::Inductance => {
            let abs = si.abs();
            if abs >= 1e-3 {
                format!("{} mH", format_num(si * 1e3))
            } else if abs >= 1e-6 {
                format!("{} µH", format_num(si * 1e6))
            } else {
                format!("{} nH", format_num(si * 1e9))
            }
        }
        Dimension::Power => {
            let abs = si.abs();
            if abs >= 1.0 || abs == 0.0 {
                format!("{} W", format_num(si))
            } else {
                format!("{} mW", format_num(si * 1e3))
            }
        }
    }
}

fn is_blank_field(s: Option<&str>) -> Option<&str> {
    let s = s?.trim();
    if s.is_empty() || s == "—" || s == "-" || s == "--" {
        None
    } else {
        Some(s)
    }
}

/// Quantities that share a unit with an operating condition but are not one.
const NOT_CONDITIONS: &[&str] = &[
    "温升",
    "纹波",
    "压差",
    "压降",
    "噪声",
    "失调",
    "误差",
    "偏差",
    "阈值",
    "静态",
    "待机",
    "休眠",
    "漏电",
    "esd",
    "ripple",
    "dropout",
    "noise",
    "offset",
    "threshold",
    "quiescent",
    "standby",
    "leakage",
    "sleep",
    "rise",
];

/// The values of `text` that say under what conditions something ran.
fn condition_values(text: &str) -> Vec<ExtractedValue> {
    let mut values = extract_values(text);
    values.retain(|v| {
        let clause = text[..v.start]
            .rsplit(['，', ',', '。', '；', ';', '、', '\n'])
            .next()
            .unwrap_or_default()
            .to_lowercase();
        !NOT_CONDITIONS.iter().any(|word| clause.contains(word))
    });
    values
}

/// The one value `text` gives on `dim`, as a range from itself to itself, or the one range.
/// `None` when it gives none, or several that differ by more than 1%.
fn unique_dim_range(values: &[ExtractedValue], dim: Dimension) -> Option<(f64, f64)> {
    let close = |a: f64, b: f64| {
        let diff = (a - b).abs();
        diff <= a.abs().max(b.abs()).max(1e-12) * 0.01
            || (dim == Dimension::Temperature && diff <= 0.5)
    };
    let mut found: Option<(f64, f64)> = None;
    for v in values.iter().filter(|v| v.dim == dim) {
        let range = v.range.unwrap_or((v.si, v.si));
        match found {
            None => found = Some(range),
            Some(seen) if close(seen.0, range.0) && close(seen.1, range.1) => {}
            Some(_) => return None,
        }
    }
    found
}

fn format_range(dim: Dimension, (low, high): (f64, f64)) -> String {
    if low == high {
        format_value(dim, high)
    } else {
        format!("{} ~ {}", format_value(dim, low), format_value(dim, high))
    }
}

/// Extract standalone IC/SMD package tokens (not embedded inside part numbers).
pub(crate) fn extract_packages(text: &str) -> Vec<String> {
    const CHIP_CODES: &[&str] = &["0201", "0402", "0603", "0805", "1206", "1210", "2512"];
    const EXACT_PKGS: &[&str] = &[
        "SOT-23-8", "SOT-23-6", "SOT-23-5", "SOT-23", "SOT-223", "SOT-89-5", "SOT-89", "SOT-143B",
        "SOT-563", "SOT-25", "TSOT-25", "SOD-523", "HSOIC-8", "SOIC-8E", "SOIC-8", "ESOP-8",
        "SO-8", "TO-220AB", "TO-220", "TO-252", "TO-263", "SMA", "SMB", "SMC",
    ];
    const PINNED_PREFIXES: &[&str] = &[
        "HTSSOP-", "TSSOP-", "VSSOP-", "SSOP-", "SOP-", "LQFP-", "TQFP-", "QFN-", "DFN-", "WSON-",
        "USON-", "LGA-", "LCC-",
    ];

    let mut found = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let ch = text[i..].chars().next().unwrap();
        if !ch.is_ascii_alphanumeric() {
            i += ch.len_utf8();
            continue;
        }
        if !is_left_boundary(text, i)
            && !text[..i]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '-')
        {
            i += ch.len_utf8();
            continue;
        }
        // Reject when immediately preceded by `-` (part of a longer hyphenated MPN like `RC-0603`).
        if text[..i].ends_with('-') {
            i += ch.len_utf8();
            continue;
        }

        let rest = &text[i..];
        let upper_rest = rest.to_ascii_uppercase();

        let mut matched_len = None;
        let mut matched_canon = None;

        for &pkg in EXACT_PKGS {
            if upper_rest.starts_with(pkg) {
                let end = i + pkg.len();
                let after_ok = end == text.len()
                    || (!text[end..].starts_with('-') && is_right_boundary(text, end));
                if after_ok {
                    matched_len = Some(pkg.len());
                    matched_canon = Some(pkg.to_owned());
                    break;
                }
            }
        }

        if matched_len.is_none() {
            for &prefix in PINNED_PREFIXES {
                if upper_rest.starts_with(prefix) {
                    let digits = scan_digits(&rest[prefix.len()..]);
                    if digits > 0 {
                        let len = prefix.len() + digits;
                        let end = i + len;
                        let after_ok = end == text.len()
                            || (!text[end..].starts_with('-') && is_right_boundary(text, end));
                        if after_ok {
                            matched_len = Some(len);
                            matched_canon = Some(format!("{prefix}{}", &rest[prefix.len()..len]));
                            break;
                        }
                    }
                }
            }
        }

        if matched_len.is_none() {
            for &code in CHIP_CODES {
                if rest.starts_with(code) {
                    let end = i + code.len();
                    let after_ok = end == text.len()
                        || (!text[end..].starts_with('-') && is_right_boundary(text, end));
                    if after_ok {
                        matched_len = Some(code.len());
                        matched_canon = Some(code.to_owned());
                        break;
                    }
                }
            }
        }

        if let (Some(len), Some(canon)) = (matched_len, matched_canon) {
            if !found.contains(&canon) {
                found.push(canon);
            }
            i += len;
        } else {
            // Skip entire alphanumeric run so we never match a suffix inside an MPN (e.g. `RC0603`).
            while i < text.len() && text.as_bytes()[i].is_ascii_alphanumeric() {
                i += 1;
            }
        }
    }
    found
}

/// Compare query operating conditions against a record's verified conditions.
/// Emits a warning ONLY when both sides have an unambiguous value on a dimension and the query
/// exceeds the recorded condition (or specifies a different package). Never hides records.
pub(crate) fn compare_conditions(
    query: &str,
    part_package: &str,
    record_conditions: &str,
    meas_voltage: Option<&str>,
    meas_load: Option<&str>,
    meas_temp: Option<&str>,
) -> Vec<String> {
    let q_vals = condition_values(query);
    let mut rec_text = String::from(record_conditions);
    for extra in [meas_voltage, meas_load, meas_temp] {
        if let Some(s) = is_blank_field(extra) {
            rec_text.push('\n');
            rec_text.push_str(s);
        }
    }
    let r_vals = condition_values(&rec_text);

    let mut warnings = Vec::new();
    for dim in [
        Dimension::Current,
        Dimension::Voltage,
        Dimension::Temperature,
        Dimension::Frequency,
    ] {
        let (Some(asked), Some(recorded)) = (
            unique_dim_range(&q_vals, dim),
            unique_dim_range(&r_vals, dim),
        ) else {
            continue;
        };
        let exceeded = if dim == Dimension::Temperature {
            // One reading speaks for the span between it and room temperature, not across zero.
            let (low, high) = match recorded {
                (low, high) if low != high => (low, high),
                (at, _) if at >= 0.0 => (0.0, at),
                (at, _) => (at, 25.0),
            };
            asked.1 > high + 0.5 || asked.0 < low - 0.5
        } else {
            asked.1 > recorded.1 * 1.01 && asked.1 > 0.0
        };
        if exceeded {
            warnings.push(format!(
                "没在这个条件下验证过：问的是 {}，记录是 {}",
                format_range(dim, asked),
                format_range(dim, recorded)
            ));
        }
    }

    let q_pkgs = extract_packages(query);
    let r_pkgs = extract_packages(part_package);
    if q_pkgs.len() == 1 && r_pkgs.len() == 1 && q_pkgs[0] != r_pkgs[0] {
        warnings.push(format!(
            "没在这个条件下验证过：问的是 {}，记录是 {}",
            q_pkgs[0], r_pkgs[0]
        ));
    }

    warnings
}
