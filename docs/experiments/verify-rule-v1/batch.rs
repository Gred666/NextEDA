// Fixed-size, preloaded input for the batched rule experiment.
include!("rule.rs");

const CAPACITY: usize = 4096;
static ROWS: std::sync::Mutex<[[i32; 3]; CAPACITY]> = std::sync::Mutex::new([[0; 3]; CAPACITY]);

// Bound the synthetic input and load it once, outside the timed calls.
#[unsafe(no_mangle)]
pub extern "C" fn put_row(index: u32, scope: i32, measured: i32, limit: i32) -> i32 {
    if let Some(row) = ROWS.lock().unwrap().get_mut(index as usize) {
        *row = [scope, measured, limit];
        return 1;
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn score(start: u32, end: u32) -> i64 {
    let rows = ROWS.lock().unwrap();
    let Some(slice) = rows.get(start as usize..end as usize) else {
        return -1;
    };
    slice
        .iter()
        .enumerate()
        .map(|(offset, &[scope, measured, limit])| {
            let ordinal = i64::from(start) + offset as i64 + 1;
            ordinal * (i64::from(check(scope, measured, limit)) + 1)
        })
        .sum()
}
