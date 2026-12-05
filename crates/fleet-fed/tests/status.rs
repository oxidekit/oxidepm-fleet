use fleet_fed::{export, registry::Registry, sign::HostKey};
use fleet_store::{private::PrivateDir, Store, StoreSettings};
use fleet_types::{Activity, IdentityResult, Label, Lane, MaskedLabel, SessionRecord};
use serde_json::{json, Value};

fn label(name: &str) -> Label {
    name.parse().unwrap()
}

fn home() -> (tempfile::TempDir, PrivateDir) {
    let temp = tempfile::tempdir().unwrap();
    let private = PrivateDir::create(&temp.path().join("fleet")).unwrap();
    (temp, private)
}

fn inventory(home: &PrivateDir, text: &str) -> Registry {
    home.replace("hosts.toml", text.as_bytes()).unwrap();
    Registry::load(home).unwrap()
}

#[test]
fn export_signatures_bind_fresh_status_to_the_enrolled_host() {
    let (_sender, sender) = home();
    let (_receiver, receiver) = home();
    let owner = inventory(&sender, "schema = 1\nlocal = 'build'\npeers = []\n");
    let key = HostKey::initialize(&sender).unwrap().public_key();
    let registry = inventory(&receiver, &format!(
        "schema = 1\nlocal = 'desk'\n[[peers]]\nname = 'build'\nsigning_key = '{key}'\n         [peers.transport]\ntransport = 'mesh'\naddress = '192.0.2.1:9620'\n"
    ));
    let snapshot = export::publish(&sender, &owner, 1000).unwrap();
    let bytes = serde_json::to_vec(&snapshot).unwrap();
    assert_eq!(
        export::verify(&bytes, &registry, &label("build"), 1010).unwrap(),
        snapshot
    );
    assert!(export::verify(&bytes, &registry, &label("unknown"), 1010).is_err());
    assert!(export::verify(&bytes, &registry, &label("build"), 969).is_err());
    assert!(export::verify(&bytes, &registry, &label("build"), 1300).is_err());
    let mut changed = snapshot;
    changed.payload.surviving_processes = 2;
    assert!(export::verify(
        &serde_json::to_vec(&changed).unwrap(),
        &registry,
        &label("build"),
        1010
    )
    .is_err());
    changed.payload.host = label("other");
    assert!(export::verify(
        &serde_json::to_vec(&changed).unwrap(),
        &registry,
        &label("build"),
        1010
    )
    .is_err());
    let other_key = HostKey::initialize(&receiver).unwrap().public_key();
    let wrong_pin = inventory(&receiver, &format!(
        "schema = 1\nlocal = 'desk'\n[[peers]]\nname = 'build'\nsigning_key = '{other_key}'\n         [peers.transport]\ntransport = 'mesh'\naddress = '192.0.2.1:9620'\n"
    ));
    assert!(export::verify(&bytes, &wrong_pin, &label("build"), 1010).is_err());
    assert!(export::publish(&sender, &owner, 999).is_err());
    assert_eq!(
        export::publish(&sender, &owner, 1001)
            .unwrap()
            .payload
            .generation,
        2
    );
}

#[test]
fn status_fields_are_an_allow_list() {
    let (_temp, home) = home();
    let owner = inventory(&home, "schema = 1\nlocal = 'build'\npeers = []\n");
    HostKey::initialize(&home).unwrap();
    let mut store = Store::open(home.path(), StoreSettings::default()).unwrap();
    let mut lane: Lane = serde_json::from_value(json!({
        "id": 5467831, "name": "compile", "project": "sample", "agent": "private-runner",
        "state": "running", "tries": 0, "waits_on": [],
        "wait_reason": "private wait detail", "hold_until": null,
        "last_output_secs": 1, "tree": null, "stuck": false,
        "brief_link": "private/brief.md", "last_commit": null, "verdict": null, "stale_since": null
    }))
    .unwrap();
    let mut other_lane = lane.clone();
    other_lane.name = "parked".into();
    other_lane.state = fleet_types::LaneState::Held;
    lane.last_commit = Some(fleet_types::LaneCommit {
        hash: "deadbeef".to_owned(),
        subject: "private commit detail".to_owned(),
        at: "2026-01-01T00:00:00Z".to_owned(),
    });
    let now = 1767225600;
    store.record_observations(&[lane, other_lane], now).unwrap();
    let row = SessionRecord {
        host: label("build"),
        lane: label("compile"),
        participant: label("runner"),
        state: Activity::Busy,
        state_since: now,
        beat_at: Some(now),
        fresh_until: Some(now + 10),
        workflow: Some(label("private-workflow")),
        workflow_started_at: Some(now),
        model: Some(label("private-model")),
        account_label: MaskedLabel::unknown(),
        identity: IdentityResult::Match,
        identity_checked_at: Some(now),
        meter_5h: None,
        meter_7d: None,
        process: None,
    };
    let mut foreign = row.clone();
    foreign.host = label("foreign");
    store.sync_sessions(vec![row, foreign], now).unwrap();
    home.replace(
        "guard-status.json",
        br#"{
        "schema_version":1,"written_at":"2026-01-01T00:00:00Z",
        "interval_seconds":10,"state":"throttle",
        "slots":{},"holds":[],"metrics":{}, "session_id":"synthetic-identifier"
    }"#,
    )
    .unwrap();
    home.replace(
        "health.json",
        &serde_json::to_vec(&json!({
            "schema": 1, "observed_at": now, "health": "degraded",
            "push_blocked": true, "push_block_lines": 2, "surviving_processes": 3
        }))
        .unwrap(),
    )
    .unwrap();
    let snapshot = export::publish(&home, &owner, now + 1).unwrap();
    let document = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(
        document,
        json!({
            "payload": {
                "schema": 1, "host": "build", "lanes": {"running": 1, "held": 1, "waiting": 0},
                "presence": [{
                    "schema": 1, "host": "build", "lane": "compile", "participant": "runner",
                    "state": "busy", "model": null, "account_label": null,
                    "identity": "match", "identity_checked_at": null, "beat_at": now
                }],
                "health": "degraded", "guard": "held", "push_blocked": true, "push_block_lines": 2,
                "surviving_processes": 3, "generation": 1, "issued_at": now + 1, "expires_at": now + 301
            },
            "signature": snapshot.signature
        })
    );
    let mut invalid: Value = document;
    invalid["payload"]["session_id"] = json!("synthetic-identifier");
    home.replace("export.json", &serde_json::to_vec(&invalid).unwrap())
        .unwrap();
    assert!(export::emit(&home, now + 1, Vec::new()).is_err());
    home.replace("export.json", &serde_json::to_vec(&snapshot).unwrap())
        .unwrap();
    let later = export::publish(&home, &owner, now + 300).unwrap().payload;
    assert_eq!(later.guard, fleet_types::GuardState::Unknown);
    assert_eq!(later.health, fleet_types::Health::Unknown);
    assert!(serde_json::to_value(&later)
        .unwrap()
        .get("push_block_lines")
        .is_none());
    assert_eq!(later.lanes.running, 0);
    assert_eq!(later.presence[0].state, Activity::Unknown);
}

#[test]
fn key_creation_is_stable_and_refuses_unsafe_modes() {
    use std::os::unix::fs::PermissionsExt;

    let (_temp, home) = home();
    let expected = HostKey::initialize(&home).unwrap().public_key();
    let key = home.path().join("host-signing.key");
    assert_eq!(
        std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(HostKey::initialize(&home).unwrap().public_key(), expected);
    for mode in [0o640, 0o604] {
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(HostKey::load(&home).is_err());
        assert!(HostKey::initialize(&home).is_err());
    }
}

#[test]
fn inventory_rejects_unknown_fields_duplicate_peers_and_invalid_jumps() {
    let (_temp, home) = home();
    let key = HostKey::initialize(&home).unwrap().public_key();
    let heading = "schema = 1\nlocal = 'desk'\n";
    let peer = |name: &str, jumps: &str| {
        format!(
        "[[peers]]\nname = '{name}'\nsigning_key = '{key}'\n[peers.transport]\n         transport = 'ssh'\naccess = 'build-export'\njumps = {jumps}\n"
    )
    };
    for config in [
        format!("{heading}extra = true\npeers = []\n"),
        format!("{heading}{}{}", peer("build", "[]"), peer("build", "[]")),
        format!("{heading}{}", peer("desk", "[]")),
        format!("{heading}{}", peer("build", "['-argument']")),
        format!("{heading}{}", peer("build", "['build-export']")),
    ] {
        home.replace("hosts.toml", config.as_bytes()).unwrap();
        assert!(Registry::load(&home).is_err());
    }
}
