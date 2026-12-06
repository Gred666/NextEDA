// Synthetic rule for issue #5. Negative distances encode absent facts at this ABI.
#[unsafe(no_mangle)]
pub extern "C" fn check(scope: i32, measured_nm: i32, limit_nm: i32) -> i32 {
    match scope {
        0 => 3, // positively outside the rule's scope
        1 if measured_nm >= 0 && limit_nm >= 0 => i32::from(measured_nm < limit_nm),
        _ => 2, // unknown applicability or missing evidence
    }
}
