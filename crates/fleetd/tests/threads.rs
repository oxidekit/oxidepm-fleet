use fleet_store::{SendMessage, Store, StoreSettings};
use fleet_types::{AuditData, AuditKind, LaneId, MessageKind, Text};
use fleetd::mailbox::thread;
use serde_json::json;

#[test]
fn thread_snapshot_orders_messages_acks_and_lane_events() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("fleet");
    let recipient: LaneId = "builder".parse().unwrap();
    let mut store = Store::open(&home, StoreSettings::default()).unwrap();
    store
        .sync_sessions(
            vec![serde_json::from_value(json!({
        "host":"desk","lane":"build","participant":"runner","state":"busy","state_since":990,
        "beat_at":990,"fresh_until":1060,"workflow":null,"workflow_started_at":null,"model":null,
        "account_label":"n***@d***.com","identity":"match","identity_checked_at":990,
        "process":null,"meter_5h":null,"meter_7d":null
    })).unwrap()],
            990,
        )
        .unwrap();
    let first = store
        .send(
            SendMessage {
                from: "runner".parse().unwrap(),
                to: recipient.clone(),
                kind: MessageKind::Notice,
                body: Text::from_terminal_input("First <sample>\u{1b}[0m\nNext line").unwrap(),
                thread: None,
                ttl_secs: None,
            },
            1000,
        )
        .unwrap();
    store
        .append_audit(
            1020,
            "fleet".parse().unwrap(),
            AuditKind::Recorded,
            "builder".parse().unwrap(),
            AuditData::None,
        )
        .unwrap();
    store
        .append_audit(
            1030,
            "fleet".parse().unwrap(),
            AuditKind::Recorded,
            "elsewhere".parse().unwrap(),
            AuditData::None,
        )
        .unwrap();
    store.ack(first, &recipient, 1040).unwrap();
    store.sync_sessions(Vec::new(), 1050).unwrap();
    let second = store
        .send(
            SendMessage {
                from: "operator".parse().unwrap(),
                to: recipient,
                kind: MessageKind::Notice,
                body: Text::new("Human joined").unwrap(),
                thread: Some(first),
                ttl_secs: None,
            },
            1080,
        )
        .unwrap();
    drop(store);

    let store = Store::open_read_only(&home).unwrap();
    let view = thread::read(&store, first, 1261).unwrap().unwrap();
    let text = view.render_text();
    assert!(!text.as_bytes().contains(&0x1b));
    assert_eq!(
        text.replace(&first.to_string(), "FIRST")
            .replace(&second.to_string(), "SECOND"),
        include_str!("fixtures/thread.txt"),
    );
}

#[test]
fn thread_times_are_written_to_the_second_in_utc() {
    for (at, time) in [
        (0, "1970-01-01 00:00:00 UTC"),
        (59, "1970-01-01 00:00:59 UTC"),
        (951_782_400, "2000-02-29 00:00:00 UTC"),
        (1_796_475_601, "2026-12-05 13:00:01 UTC"),
        (4_102_444_800, "2100-01-01 00:00:00 UTC"),
        (253_402_207_201, "9999-12-30 22:00:01 UTC"),
        (253_402_300_799, "9999-12-31 23:59:59 UTC"),
        (253_402_300_800, "Unix 253402300800"),
        (u64::MAX, "Unix 18446744073709551615"),
    ] {
        let view = thread::ThreadView {
            id: fleet_types::Hex::new([0; 16]),
            entries: vec![thread::Entry {
                at,
                data: thread::EntryData::LaneEvent {
                    lane: "build".parse().unwrap(),
                    event: AuditKind::GateVerdict,
                    seq: 1,
                },
            }],
        };
        let expected = format!("{time}  Lane build · gate verdict");
        assert_eq!(view.render_text().lines().nth(1), Some(expected.as_str()));
    }
}
