use std::process::Command;

#[test]
fn federation_commands_are_available() {
    let result = Command::new(env!("CARGO_BIN_EXE_fleet"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(result.status.success());
    let help = String::from_utf8(result.stdout).unwrap();
    assert!(help.contains("  hosts "));
    assert!(help.contains("  export "));
}
