// Synthetic nm facts after geometry extraction. Not fabrication limits.
pub type Row = (u32, i64, i64, i64);

pub fn evaluate(rows: &[Row]) -> Vec<u8> {
    rows.iter()
        .map(|&(kind, a, b, min)| {
            let good = match kind {
                0 => return 3,                              // outside the selected process
                _ if min <= 0 || a < 0 => return 2,         // missing/invalid
                1 | 2 => a >= min,                          // trace width or clearance
                3 if b > 0 && a >= b => (a - b) / 2 >= min, // concentric annular ring
                _ => return 2,
            };
            u8::from(!good)
        })
        .collect()
}
