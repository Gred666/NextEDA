use std::process::Command;

#[test]
fn version_reports_the_package_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_resonance-core"))
        .arg("--version")
        .output()
        .expect("run resonance-core");

    assert!(output.status.success());
    let expected = format!("resonance-core {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(output.stderr.is_empty());
}
