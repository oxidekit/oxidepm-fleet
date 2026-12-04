use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use serde_json::{json, Value};

#[test]
fn gate_cli_records_a_project_override_and_evidence_reference() {
    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let policies = home.path().join("policies");
    fs::create_dir(&policies).unwrap();
    fs::set_permissions(&policies, fs::Permissions::from_mode(0o700)).unwrap();
    let file = policies.join("sample.toml");
    fs::write(&file, "all_high = true\nhigh_required = 'one-review'").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let fixture = home.path().join("diff.json");
    fs::write(
        &fixture,
        json!({
            "key":{"project":"sample","lane":"docs","revision":"revision"},
            "author":"owner","public":false,"added":2,"removed":0,"paths":["README.md"]
        })
        .to_string(),
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_fleet"))
            .env("FLEET_HOME", home.path())
            .args(args)
            .output()
            .unwrap()
    };
    let classify = run(&[
        "gate",
        "assess",
        "--fixture",
        fixture.to_str().unwrap(),
        "--json",
    ]);
    assert!(
        classify.status.success(),
        "{}",
        String::from_utf8_lossy(&classify.stderr)
    );
    let assessment: Value = serde_json::from_slice(&classify.stdout).unwrap();
    assert_eq!(assessment["assessment"]["tier"], "high");
    assert_eq!(assessment["assessment"]["required"], "one-review");
    let verdict = run(&[
        "gate",
        "verdict",
        "--project",
        "sample",
        "--lane",
        "docs",
        "--revision",
        "revision",
        "--evidence",
        "ledger-fixture",
        "--checker",
        "peer",
        "--checks-passed",
        "--verdict",
        "merge",
        "--json",
    ]);
    assert!(
        verdict.status.success(),
        "{}",
        String::from_utf8_lossy(&verdict.stderr)
    );
    let result: Value = serde_json::from_slice(&verdict.stdout).unwrap();
    assert_eq!(result["evidence"], "ledger-fixture");
    assert_eq!(result["verdict"], "merge");
    assert_eq!(result["checks_passed"], true);
    let saved = run(&[
        "gate",
        "show",
        "--project",
        "sample",
        "--lane",
        "docs",
        "--revision",
        "revision",
        "--json",
    ]);
    assert!(saved.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&saved.stdout).unwrap(),
        result
    );
}
