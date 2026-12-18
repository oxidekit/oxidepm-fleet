use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use fleet_store::{Store, StoreSettings};
use fleet_types::Label;
use fleetd::presence::{check_fixture_identity, IdentityBook, SessionRegistry};
use serde_json::{json, Value};

const FLEET: &str = env!("CARGO_BIN_EXE_fleet");
const COLLECTOR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../collectors/identity-from-json.sh"
);

fn private_directory(path: &Path) {
    if !path.exists() {
        fs::create_dir(path).unwrap();
    }
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn private_json(path: &Path, value: Value) {
    fs::write(path, value.to_string()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn mismatch_returns_three_and_private_values_stay_out_of_every_view() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    private_directory(root);
    let raw = root.join("identity-fixtures");
    private_directory(&raw);
    let raw_beat = root.join("presence");
    private_directory(&raw_beat);

    let email = "session-input-probe@example.invalid";
    let second = format!("{}{}", "ghp_", "u".repeat(35));
    let session = "private-session-canary-927409";
    let canaries = [email, second.as_str(), session];
    let identity = raw.join("work.json");
    private_json(
        &identity,
        json!({"email":email,"other":second,"session":session}),
    );
    private_json(
        &root.join("participants.json"),
        json!({"schema":1,"participants":[
            {"id":{"host":"local","lane":"build","participant":"runner"},"cadence":"automated","account":"work"}
        ]}),
    );
    let now = fleetd::unix_now().unwrap();
    private_json(
        &raw_beat.join("local~build~runner.json"),
        json!({
            "schema":1,"host":"local","lane":"build","participant":"runner","state":"busy",
            "at":now,"seq":1,"model":null,"workflow":null,"workflow_started_at":null,
            "email":email,"other":second,"session":session
        }),
    );
    let raw_meters = root.join("meters.json");
    private_json(
        &raw_meters,
        json!({"schema":1,"meters":[],"email":email,"other":second,"session":session}),
    );
    let account = Label::new("work").unwrap();
    IdentityBook::open(root)
        .unwrap()
        .enroll(&account, "fixture-owner@example.invalid")
        .unwrap();
    check_fixture_identity(root, &account, &identity, "/email", now, true).unwrap();
    let mut store = Store::open(root, StoreSettings::default()).unwrap();
    SessionRegistry::open(root)
        .unwrap()
        .refresh(&mut store, now)
        .unwrap();
    let (records, sampled_at) = store.sessions(now).unwrap();
    let web = fleet_web::session_rows_json(&records, sampled_at, 600).unwrap();
    let audit = serde_json::to_vec(&store.audit_entries(10).unwrap()).unwrap();
    let text = Command::new(FLEET)
        .env("FLEET_HOME", root)
        .arg("sessions")
        .output()
        .unwrap();
    let json = Command::new(FLEET)
        .env("FLEET_HOME", root)
        .args(["sessions", "--json"])
        .output()
        .unwrap();
    assert_eq!(text.status.code(), Some(3));
    assert_eq!(json.status.code(), Some(3));
    assert!(text
        .stdout
        .starts_with(b"IDENTITY MISMATCH: lane build participant runner\n"));
    assert!(json
        .stderr
        .starts_with(b"IDENTITY MISMATCH: lane build participant runner\n"));
    let decoded: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(decoded[0]["identity"], "mismatch");
    assert_eq!(decoded[0]["meters"]["5h"]["status"], "unknown");
    assert_eq!(decoded[0]["state"], "unknown");
    assert_eq!(decoded[0]["process"], Value::Null);
    let mut checked = vec![
        web,
        audit,
        text.stdout,
        text.stderr,
        json.stdout,
        json.stderr,
    ];
    for name in [
        "fleet.sqlite3",
        "fleet.sqlite3-wal",
        "fleet.sqlite3-shm",
        "identity-results/work.json",
        "presence/.receiver.json",
    ] {
        if let Ok(bytes) = fs::read(root.join(name)) {
            checked.push(bytes);
        }
    }
    for bytes in checked {
        for canary in canaries {
            assert!(!bytes
                .windows(canary.len())
                .any(|window| window == canary.as_bytes()));
        }
    }
}

#[test]
fn collector_only_reads_the_named_private_fixture() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    private_directory(root);
    let raw = root.join("identity-fixtures");
    private_directory(&raw);
    let fixture = raw.join("work.json");
    let email = "fixture-owner@example.invalid";
    private_json(&fixture, json!({"email":email}));
    IdentityBook::open(root)
        .unwrap()
        .enroll(&Label::new("work").unwrap(), email)
        .unwrap();
    let path = format!(
        "{}:/usr/bin:/bin",
        Path::new(FLEET).parent().unwrap().display()
    );
    let output = Command::new(COLLECTOR)
        .env("PATH", &path)
        .env("FLEET_HOME", root)
        .arg(&fixture)
        .arg("/email")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"match\n");
    assert!(!root.join("identity-results").exists());

    let attempt = Command::new("unshare").arg("--mount").arg("--").arg("sh").arg("-c")
        .arg("mount --bind \"$1\" \"$1\" && mount -o remount,bind,ro \"$1\" || exit 77; shift; exec \"$@\"")
        .arg("sh").arg(root).arg(COLLECTOR).arg(&fixture).arg("/email")
        .env("PATH", &path).env("FLEET_HOME", root).output();
    match attempt {
        Ok(output) if output.status.success() => assert_eq!(output.stdout, b"match\n"),
        Ok(output)
            if output.status.code() == Some(77)
                || String::from_utf8_lossy(&output.stderr).contains("Operation not permitted") =>
        {
            eprintln!("Read-only mount proof is unavailable on this host.");
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Read-only mount proof requires unshare.");
        }
        result => panic!("read-only collector proof failed: {result:?}"),
    }

    fs::set_permissions(&fixture, fs::Permissions::from_mode(0o644)).unwrap();
    let output = Command::new(COLLECTOR)
        .env("PATH", &path)
        .env("FLEET_HOME", root)
        .arg(&fixture)
        .arg("/email")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(output.stdout, b"unknown\n");
}

#[test]
fn collector_treats_file_and_pointer_as_positional_arguments() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("-home");
    private_directory(&root);
    let raw = root.join("identity-fixtures");
    private_directory(&raw);
    let fixture = raw.join("-work.json");
    let email = "fixture-owner@example.invalid";
    private_json(&fixture, json!({"email": email}));
    IdentityBook::open(&root)
        .unwrap()
        .enroll(&Label::new("-work").unwrap(), email)
        .unwrap();
    let path = format!(
        "{}:/usr/bin:/bin",
        Path::new(FLEET).parent().unwrap().display()
    );
    let output = Command::new(COLLECTOR)
        .current_dir(temp.path())
        .env("PATH", &path)
        .env("FLEET_HOME", "-home")
        .arg("-home/identity-fixtures/-work.json")
        .arg("/email")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"match\n");
    assert!(!root.join("identity-results").exists());

    let flag_pointer = Command::new(COLLECTOR)
        .current_dir(temp.path())
        .env("PATH", &path)
        .env("FLEET_HOME", "-home")
        .arg("-home/identity-fixtures/-work.json")
        .arg("--record")
        .output()
        .unwrap();
    assert!(!flag_pointer.status.success());
    assert_eq!(flag_pointer.stdout, b"unknown\n");
    assert!(!root.join("identity-results").exists());
}
