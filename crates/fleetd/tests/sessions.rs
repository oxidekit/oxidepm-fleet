use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use fleet_store::{Store, StoreSettings};
use fleet_types::{Activity, AuditKind, IdentityResult, Label, Lane};
use fleetd::presence::{
    check_fixture_identity, BeatInput, IdentityBook, ParticipantId, Presence, Registry,
};
use serde_json::json;

fn write(path: &Path, data: &serde_json::Value) {
    fs::write(path, data.to_string()).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn joins_process_evidence_without_changing_reported_activity() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let participants = json!({"schema":1,"participants":[
        {"id":{"host":"local","lane":"build","participant":"runner"},"cadence":"automated","account":"work"},
        {"id":{"host":"local","lane":"build","participant":"operator"},"cadence":"human","account":null},
        {"id":{"host":"local","lane":"queued","participant":"operator"},"cadence":"human","account":null}
    ]});
    write(&root.join("participants.json"), &participants);
    let input = root.join("identity-fixtures");
    fs::create_dir(&input).unwrap();
    fs::set_permissions(&input, fs::Permissions::from_mode(0o700)).unwrap();
    let identity = IdentityBook::open(root).unwrap();
    let account = Label::new("work").unwrap();
    identity
        .enroll(&account, "fixture-owner@example.invalid")
        .unwrap();
    let fixture = input.join("work.json");
    write(
        &fixture,
        &json!({"profile":{"address":"fixture-other@example.invalid"}}),
    );
    let now = fleetd::unix_now().unwrap();
    assert_eq!(
        check_fixture_identity(root, &account, &fixture, "/profile/address", now, true).unwrap(),
        IdentityResult::Mismatch
    );
    assert!(check_fixture_identity(
        root,
        &account,
        &root.join("participants.json"),
        "/email",
        now,
        false
    )
    .is_err());

    let presence = Presence::open(root, Registry::load(root).unwrap()).unwrap();
    presence
        .beat(
            BeatInput {
                id: ParticipantId {
                    host: Label::new("local").unwrap(),
                    lane: Label::new("build").unwrap(),
                    participant: Label::new("runner").unwrap(),
                },
                state: Activity::Busy,
                model: Some(Label::new("sample-model").unwrap()),
                workflow: Some(Label::new("build").unwrap()),
                workflow_started_at: Some(now - 9),
            },
            now,
        )
        .unwrap();
    write(
        &root.join("meters.json"),
        &json!({"schema":1,"meters":[{"account":"work","window":"5h","used_pct":20,"observed_at":now-3,"expires_at":now+100}]}),
    );
    let mut store = Store::open(root, StoreSettings::default()).unwrap();
    let mut lane: Lane = serde_json::from_value(json!({
        "id":3,"name":"build","project":null,"agent":null,"state":"running","tries":0,
        "waits_on":[],"wait_reason":null,"hold_until":null,"last_output_secs":601,"stuck":true,
        "tree":null,"verdict":null,"last_commit":null,"stale_since":null
    }))
    .unwrap();
    store.record_observations(&[lane.clone()], now).unwrap();

    let run = Command::new(env!("CARGO_BIN_EXE_fleetd"))
        .arg("--once")
        .env("FLEET_HOME", root)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let (rows, view_time) = store.sessions(now).unwrap();
    assert_eq!(rows.len(), 3);
    let busy = rows
        .iter()
        .find(|row| row.participant.as_str() == "runner")
        .unwrap();
    let busy_view = busy.view(view_time, 600);
    assert_eq!(busy_view.state, Activity::Busy);
    assert_eq!(
        busy_view.process.unwrap().state,
        fleet_types::LaneState::Running
    );
    assert_eq!(busy_view.flags, ["identity_mismatch", "busy_but_silent"]);
    assert_eq!(busy_view.meters.hours_5.used_pct, Some(20.0));
    assert_eq!(busy_view.meters.days_7.status, "unknown");
    let stale = busy.view(now + 61, 600);
    assert!(stale.stale);
    assert_eq!(stale.heartbeat_age, Some(61));
    assert_eq!(stale.state, Activity::Unknown);
    assert!(rows
        .iter()
        .find(|row| row.lane.as_str() == "queued")
        .unwrap()
        .process
        .is_none());
    assert_eq!(store.verify_chain().unwrap(), 4);

    let mut registry = fleetd::presence::SessionRegistry::open(root).unwrap();
    registry.refresh(&mut store, view_time).unwrap();
    assert_eq!(store.sessions(view_time).unwrap().0, rows);
    assert_eq!(store.verify_chain().unwrap(), 4);

    lane.stuck = false;
    store.record_observations(&[lane], now + 2).unwrap();
    let mut reduced = participants;
    reduced["participants"].as_array_mut().unwrap().pop();
    write(&root.join("participants.json"), &reduced);
    write(
        &fixture,
        &json!({"profile":{"address":"fixture-owner@example.invalid"}}),
    );
    check_fixture_identity(root, &account, &fixture, "/profile/address", now + 2, true).unwrap();
    registry.refresh(&mut store, now + 2).unwrap();
    let kinds: Vec<_> = store
        .audit_entries(10)
        .unwrap()
        .into_iter()
        .map(|row| row.kind)
        .collect();
    assert_eq!(
        &kinds[4..],
        [AuditKind::SessionIdentityChanged, AuditKind::SessionLost]
    );
    assert_eq!(store.sessions(now + 2).unwrap().0.len(), 2);
}
