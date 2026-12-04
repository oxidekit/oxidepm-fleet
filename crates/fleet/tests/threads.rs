use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use fleet_store::{Store, StoreSettings};
use fleetd::unix_now;
use serde_json::{json, Value};

fn cli(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fleet"))
        .env("FLEET_HOME", home)
        .args(args)
        .output()
        .unwrap()
}

fn success(home: &Path, args: &[&str]) -> String {
    let output = cli(home, args);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr),
    );
    String::from_utf8(output.stdout).unwrap()
}

fn send(home: &Path, sender: &str, recipient: &str, extra: &[&str]) -> String {
    let mut args = vec![
        "msg",
        "send",
        "--from",
        sender,
        "--to",
        recipient,
        "--kind",
        "notice",
        "--text",
        "Fixture <sample> update",
    ];
    args.extend(extra);
    success(home, &args).trim().to_owned()
}

#[test]
fn a_busy_recipient_gets_the_inbox_file_and_cli_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("fleet");
    let now = unix_now().unwrap();
    let mut store = Store::open(&home, StoreSettings::default()).unwrap();
    store
        .sync_sessions(
            vec![serde_json::from_value(json!({
        "host":"workstation","lane":"builder","participant":"builder","state":"busy",
        "state_since":now,"beat_at":now,"fresh_until":now+600,"workflow":"compile",
        "workflow_started_at":now,"model":"worker","account_label":"b***@d***.com",
        "identity":"match","identity_checked_at":now,"process":null,"meter_5h":null,"meter_7d":null
    })).unwrap()],
            now,
        )
        .unwrap();
    drop(store);

    let id = send(&home, "operator", "builder", &[]);
    let inbox = home.join("inbox/builder.json");
    let snapshot = || serde_json::from_slice::<Value>(&fs::read(&inbox).unwrap()).unwrap();
    assert_eq!(
        fs::metadata(&inbox).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(inbox.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(snapshot()["recipient"], "builder");
    assert_eq!(snapshot()["messages"][0]["message"]["id"], id);
    assert_eq!(
        snapshot()["messages"][0]["message"]["body"]["untrusted"],
        true
    );
    assert_eq!(snapshot()["messages"][0]["state"], "pending");

    let output = success(&home, &["inbox", "builder", "--json"]);
    let inbox_cli: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(inbox_cli[0]["id"], id);
    assert_eq!(snapshot()["messages"][0]["state"], "delivered");

    success(&home, &["msg", "ack", &id, "--by", "builder"]);
    assert_eq!(snapshot()["messages"], json!([]));
}

#[test]
fn a_human_can_join_a_thread_and_record_a_scoped_relay_request() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("fleet");
    let thread = send(&home, "runner", "builder", &[]);
    let reply = send(&home, "operator", "builder", &["--thread", &thread]);
    let raw = success(&home, &["thread", "show", &thread]);
    assert!(raw.contains("[untrusted]"));
    assert!(raw.contains("unacked for "));
    assert!(!raw.as_bytes().contains(&0x1b));
    let output = success(&home, &["thread", "show", &thread, "--json"]);
    let view: Value = serde_json::from_str(&output).unwrap();
    let messages = view["entries"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert!(messages
        .iter()
        .any(|row| row["id"] == reply && row["agent"] == "operator"));

    let forbidden = cli(
        &home,
        &[
            "thread",
            "request-relay",
            &reply,
            "--recipient",
            "other",
            "--target",
            "seat",
            "--peer",
            "desk",
        ],
    );
    assert!(!forbidden.status.success());
    let request = success(
        &home,
        &[
            "thread",
            "request-relay",
            &reply,
            "--recipient",
            "builder",
            "--target",
            "seat",
            "--peer",
            "desk",
        ],
    );
    let value: Value = serde_json::from_str(&request).unwrap();
    assert_eq!(value["message_id"], reply);
    assert_eq!(value["status"], "relay adapter not available");
    assert_eq!(value["body_bytes"], "Fixture <sample> update".len());
    assert!(value.get("body").is_none());
    assert_eq!(value["sha256"].as_str().unwrap().len(), 64);
}

#[test]
fn an_unavailable_inbox_file_keeps_cli_delivery_available() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("fleet");
    drop(Store::open(&home, StoreSettings::default()).unwrap());
    fs::write(home.join("inbox"), "fixture").unwrap();
    let id = send(&home, "runner", "builder", &[]);
    let output = success(&home, &["inbox", "builder", "--json"]);
    let messages: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(messages[0]["id"], id);
    assert_eq!(fs::read_to_string(home.join("inbox")).unwrap(), "fixture");
}
