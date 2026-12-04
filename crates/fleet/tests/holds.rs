use std::process::Command;

#[test]
fn confirmed_hold_cli_uses_only_the_host_command() {
    let python = std::env::var_os("FLEET_PYTHON").unwrap_or_else(|| "python3".into());
    let status = Command::new(python)
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/holds_test.py"))
        .arg(env!("CARGO_BIN_EXE_fleet"))
        .status()
        .unwrap();
    assert!(status.success());
}
