use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use fleet_store::Store;
use fleet_types::{AuditData, AuditKind, Label};

#[test]
fn route_explains_the_choice_and_audits_only_decision_data() {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let config = dir.path().join("fleet.toml");
    fs::write(
        &config,
        include_str!("../../fleetd/tests/fixtures/fleet.toml"),
    )
    .unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_fleet"))
        .env("FLEET_HOME", dir.path())
        .args([
            "route",
            "--project",
            "sample",
            "--capability",
            "docs",
            "--explain",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let output: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
    assert_eq!(output["chosen"], "thorough");
    assert_eq!(output["explain"][0]["reasons"][0], "quota unknown");
    assert_eq!(output["explain"][1]["reasons"][0], "missing capability");
    let mut store = Store::open_read_only(dir.path()).unwrap();
    assert_eq!(store.verify_chain().unwrap(), 1);
    let rows = store.audit_entries(1).unwrap();
    assert_eq!(rows[0].kind, AuditKind::RouterDecision);
    assert_eq!(rows[0].subject.as_str(), "sample");
    assert_eq!(
        rows[0].data,
        AuditData::Route {
            chosen: Some(Label::new("thorough").unwrap()),
            candidates: 2,
            eligible: 1
        }
    );
    assert!(!serde_json::to_string(&rows).unwrap().contains("slot-a"));
}
