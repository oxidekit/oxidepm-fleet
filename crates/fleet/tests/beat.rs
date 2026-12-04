use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn cli_writes_a_heartbeat_only_for_a_registered_participant() {
    let root = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let registry = root.path().join("participants.json");
    fs::write(
        &registry,
        br#"{"schema":1,"participants":[{"id":{"host":"local","lane":"build","participant":"runner"},"cadence":"automated"}]}"#,
    )
    .unwrap();
    fs::set_permissions(&registry, fs::Permissions::from_mode(0o600)).unwrap();
    let call = |participant| {
        Command::new(env!("CARGO_BIN_EXE_fleet"))
            .args([
                "beat",
                "--host",
                "local",
                "--lane",
                "build",
                "--participant",
                participant,
                "--state",
                "waiting-input",
            ])
            .env("HOME", root.path())
            .env("FLEET_HOME", root.path())
            .env("OXIDEPM_HOME", root.path().join("oxidepm"))
            .output()
            .unwrap()
    };
    assert!(!call("unknown").status.success());
    for expected in [b"1\n", b"2\n"] {
        let result = call("runner");
        assert!(result.status.success(), "{:?}", result.stderr);
        assert_eq!(result.stdout, expected);
    }
    let path = root.path().join("presence/local~build~runner.json");
    let heartbeat: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(heartbeat["state"], "waiting_input");
    assert_eq!(heartbeat["seq"], 2);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o7777,
        0o600
    );
    assert!(!root.path().join("fleet.sqlite3").exists());
}
