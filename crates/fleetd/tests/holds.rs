use std::fs;
use std::os::unix::fs::PermissionsExt;

use fleet_store::{Store, StoreSettings};
use fleet_types::{AuditData, HoldFeed, HoldOrigin, Label, StickyRecord};
use fleetd::{
    holds::{clean_reason, core_holds, guard_holds, refresh_core, RoutingHolds},
    router::HoldSource,
};
use serde_json::json;

fn label(s: &str) -> Label {
    Label::new(s).unwrap()
}

#[test]
fn an_observed_hold_marks_waiting_clears_sticky_once_and_expires() {
    let home = tempfile::tempdir().unwrap();
    fs::set_permissions(home.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let mut store = Store::open(home.path(), StoreSettings::default()).unwrap();
    let project = label("sample");
    let lane = label("compile");
    let now = 1_767_225_600;
    let sticky = || StickyRecord {
        lane: lane.clone(),
        agent: label("fast"),
        account: label("work"),
        chosen_at: now,
    };
    let draft = store.routing_inputs(&lane, &project, now).unwrap();
    assert!(store
        .commit_route(
            &draft,
            &lane,
            project.clone(),
            Some(sticky()),
            AuditData::None,
            now
        )
        .unwrap());
    let snapshot = json!({"schema":1,"apps":[
        {"name":"sample","state":"running","hold_reason":"Sentinel login circuit breaker",
         "hold_until":"2026-01-01T00:00:30Z","wait_reason":null},
        {"name":"ordinary","state":"waiting","hold_reason":null,"hold_until":null,"wait_reason":"dependency"}
    ]});
    let rows = core_holds(snapshot.to_string().as_bytes(), &[], now).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, HoldOrigin::Sentinel);
    let path = home.path().join("hold-observations.json");
    fs::write(&path, snapshot.to_string()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    fs::File::open(path)
        .unwrap()
        .set_times(
            fs::FileTimes::new()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(now)),
        )
        .unwrap();
    refresh_core(home.path(), &mut store, now).unwrap();
    assert!(!store
        .commit_route(
            &draft,
            &lane,
            project.clone(),
            Some(sticky()),
            AuditData::None,
            now
        )
        .unwrap());
    let inputs = store.routing_inputs(&lane, &project, now).unwrap();
    assert!(inputs.sticky.is_none());
    assert_eq!(
        inputs.holds.rows[0].waiting,
        "waiting: Sentinel login circuit breaker"
    );
    let sources = RoutingHolds {
        panel: &inputs.holds,
        lane: &lane,
    };
    assert_eq!(
        sources.project(&project, now).unwrap().until,
        Some(now + 30)
    );
    refresh_core(home.path(), &mut store, now + 1).unwrap();
    assert_eq!(store.hold_source_time(HoldFeed::Core).unwrap(), Some(now));
    store.sync_holds(HoldFeed::Core, rows, now + 1).unwrap();
    assert!(store
        .commit_route(
            &inputs,
            &lane,
            project.clone(),
            None,
            AuditData::None,
            now + 1
        )
        .unwrap());
    let panel = store.holds(now + 30).unwrap();
    assert!(panel.rows.is_empty());
    assert!(RoutingHolds {
        panel: &panel,
        lane: &lane
    }
    .project(&project, now + 30)
    .is_none());
}

#[test]
fn holds_use_known_sources_and_clean_bounded_text() {
    let now = 1_767_225_600;
    let snapshot = json!({"schema":1,"apps":[
        {"name":"sample","state":"waiting","hold_reason":"operator pause","hold_until":null,"wait_reason":null}
    ]});
    let rows = core_holds(snapshot.to_string().as_bytes(), &[], now).unwrap();
    assert_eq!(rows[0].source, HoldOrigin::Unknown);
    let guard = json!({"exit_code":0,"result":{"active_holds":[
        {"tag":"account:work","reason":"capacity","expires_at":"2026-01-01T00:00:15Z"},
        {"tag":"account:work","reason":"budget","expires_at":"2026-01-01T00:00:30Z"}
    ]}});
    let rows = guard_holds(guard.to_string().as_bytes(), now).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].source, HoldOrigin::Guard);
    assert_eq!(rows[0].account, Some(label("work")));
    assert_eq!(rows[0].until, Some(now + 30));
    let cleaned = clean_reason(&format!("\x1b[31mPause\x1b[0m\n{}", "é".repeat(140))).unwrap();
    assert!(cleaned.as_str().starts_with("Pause "));
    assert_eq!(cleaned.as_str().len(), 256);
}

/// Shared RFC 3339 inputs with the instant each names, or null when refused.
fn timestamp_cases() -> Vec<(String, Option<(i64, u32)>)> {
    let rows: serde_json::Value = serde_json::from_str(include_str!(
        "../../fleet-types/tests/fixtures/rfc3339.json"
    ))
    .unwrap();
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["input"].as_str().unwrap().to_owned(),
                serde_json::from_value(row["instant"].clone()).unwrap(),
            )
        })
        .collect()
}

#[test]
fn hold_expiry_timestamps_name_the_pinned_seconds() {
    for (input, instant) in timestamp_cases() {
        let seconds = instant.and_then(|(seconds, _)| u64::try_from(seconds).ok());
        assert_eq!(fleetd::holds::timestamp(&input).ok(), seconds, "{input:?}");
    }
}
