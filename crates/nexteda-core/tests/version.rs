use std::process::Command;

#[test]
fn version_reports_the_package_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_nexteda-core"))
        .arg("--version")
        .output()
        .expect("run nexteda-core");

    assert!(output.status.success());
    let expected = format!("nexteda-core {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(output.stdout, expected.as_bytes());
    assert!(output.stderr.is_empty());
}
