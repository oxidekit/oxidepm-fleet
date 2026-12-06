use std::process::Command;

#[test]
fn synthetic_inputs_stay_out_of_fleet_outputs() {
    let python = std::env::var_os("FLEET_PYTHON").unwrap_or_else(|| "python3".into());
    let result = Command::new(python)
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/security/privacy_test.py"
        ))
        .arg(env!("CARGO_BIN_EXE_fleet"))
        .status()
        .expect("run Fleet privacy tests");
    assert!(result.success());
}
