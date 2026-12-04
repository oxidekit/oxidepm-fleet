use std::path::Path;
use std::process::Command;

#[test]
fn local_cli_uses_the_untrusted_renderer() {
    let python = std::env::var_os("FLEET_PYTHON").unwrap_or_else(|| "python3".into());
    let status = Command::new(python)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mailbox_test.py"))
        .arg(env!("CARGO_BIN_EXE_fleet"))
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn mailbox_has_no_execution_or_approval_entry_points() {
    let sources = [
        include_str!("../src/mailbox.rs"),
        include_str!("../../fleet-store/src/mailbox.rs"),
    ];
    for source in sources {
        for forbidden in [
            "std::process",
            "Command::new",
            "ApprovalRequest",
            "RelayRequest",
        ] {
            assert!(!source.contains(forbidden));
        }
    }
}

#[test]
fn mailbox_corpus_uses_the_untrusted_renderer_on_a_terminal() {
    let python = std::env::var_os("FLEET_PYTHON").unwrap_or_else(|| "python3".into());
    let status = Command::new(python)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/mailbox_limits_test.py"))
        .arg(env!("CARGO_BIN_EXE_fleet"))
        .status()
        .unwrap();
    assert!(status.success());
}
