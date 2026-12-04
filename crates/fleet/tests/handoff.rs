use std::path::Path;
use std::process::Command;

#[test]
fn signed_offers_require_a_bound_human_approval() {
    let python = std::env::var_os("FLEET_PYTHON").unwrap_or_else(|| "python3".into());
    assert!(Command::new(python)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/handoff_test.py"))
        .arg(env!("CARGO_BIN_EXE_fleet"))
        .status()
        .unwrap()
        .success());
}
