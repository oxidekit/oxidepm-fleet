use std::num::NonZeroU32;
use std::os::unix::fs::PermissionsExt;

use fleet_store::{DeliveryState, MailboxLimits, SendMessage, Store, StoreError, StoreSettings};
use fleet_types::{AuditKind, Label, LaneId, MessageKind, Text};
use serde_json::json;

fn open() -> (tempfile::TempDir, Store) {
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Store::open(dir.path(), StoreSettings::default()).unwrap();
    (dir, store)
}

fn message(from: &str, to: &str) -> SendMessage<LaneId> {
    SendMessage {
        from: Label::new(from).unwrap(),
        to: LaneId::new(to).unwrap(),
        kind: MessageKind::Notice,
        body: Text::new("synthetic update").unwrap(),
        thread: None,
        ttl_secs: None,
    }
}

fn positive(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).unwrap()
}

#[test]
fn sender_rate_limit_refuses_and_audits_then_refills() {
    let (_home, mut store) = open();
    let limits = MailboxLimits {
        per_minute: positive(20),
        burst: positive(2),
        ..Default::default()
    };
    for _ in 0..2 {
        store
            .send_with_limits(message("build", "operator"), 100, limits)
            .unwrap();
    }
    assert!(matches!(
        store.send_with_limits(message("build", "other"), 100, limits),
        Err(StoreError::MailboxRateLimited(_))
    ));
    assert!(matches!(
        store.send_with_limits(message("build", "operator"), 99, limits),
        Err(StoreError::MailboxRateLimited(_))
    ));
    store
        .send_with_limits(message("other", "operator"), 100, limits)
        .unwrap();
    store
        .send_with_limits(message("build", "operator"), 103, limits)
        .unwrap();
    let rows = store.audit_entries(20).unwrap();
    let refusals: Vec<_> = rows
        .iter()
        .filter(|row| row.kind == AuditKind::MessageRateLimited)
        .collect();
    assert_eq!(refusals.len(), 2);
    assert_eq!(refusals[1].data, fleet_types::AuditData::Count { count: 2 });
    assert_eq!(store.verify_chain().unwrap(), 6);
}

#[test]
fn inbox_cap_expires_the_oldest_with_bounded_audit() {
    let (_home, mut store) = open();
    let limits = MailboxLimits {
        inbox_max: positive(2),
        ..Default::default()
    };
    let recipient = LaneId::new("operator").unwrap();
    let mut ids = Vec::new();
    for at in [100, 100, 100, 100, 160] {
        ids.push(
            store
                .send_with_limits(message("build", "operator"), at, limits)
                .unwrap(),
        );
    }
    let rows = store.list_inbox(&recipient, 160, true, 10).unwrap();
    for id in &ids[..3] {
        assert!(rows
            .iter()
            .any(|row| row.message.id == *id && row.state == DeliveryState::Expired));
    }
    let events = store.audit_entries(20).unwrap();
    let notices: Vec<_> = events
        .into_iter()
        .filter(|entry| entry.kind == AuditKind::InboxLimit)
        .collect();
    assert_eq!(notices.len(), 2);
    assert_eq!(
        notices[1].data,
        fleet_types::AuditData::MailboxLimit {
            recipient,
            count: 2
        }
    );
}

#[test]
fn unordered_pair_pauses_and_resume_releases_deferred_messages() {
    let (_home, mut store) = open();
    let limits = MailboxLimits {
        loop_messages: positive(2),
        loop_minutes: positive(1),
        ..Default::default()
    };
    let destination = LaneId::new("operator").unwrap();
    let first = store
        .send_with_limits(message("build", "operator"), 100, limits)
        .unwrap();
    store
        .send_with_limits(message("operator", "build"), 101, limits)
        .unwrap();
    let delayed = store
        .send_with_limits(message("build", "operator"), 102, limits)
        .unwrap();
    assert!(store.message(delayed, &destination, 102).unwrap().is_none());
    assert!(store.ack(delayed, &destination, 102).is_err());
    let thread = &store.threads(Some(&destination)).unwrap()[0];
    assert_eq!(thread.id, first);
    assert_eq!(thread.paused_at, Some(102));
    assert_eq!(
        store.list_inbox(&destination, 103, true, 10).unwrap().len(),
        1
    );
    assert!(store.resume_thread(thread.id, 103).unwrap());
    assert!(!store.resume_thread(thread.id, 104).unwrap());
    assert_eq!(
        store.list_inbox(&destination, 104, true, 10).unwrap().len(),
        2
    );
    assert!(store.threads(Some(&destination)).unwrap().is_empty());

    for at in [200, 260, 320] {
        store
            .send_with_limits(message("build", "operator"), at, limits)
            .unwrap();
    }
    assert!(store.threads(Some(&destination)).unwrap().is_empty());
    let audit = store.audit_entries(20).unwrap();
    assert_eq!(
        audit
            .iter()
            .filter(|entry| entry.kind == AuditKind::ThreadPaused)
            .count(),
        1
    );
    assert_eq!(
        audit
            .iter()
            .filter(|entry| entry.kind == AuditKind::ThreadResumed)
            .count(),
        1
    );
}

#[test]
fn binds_only_lanes_in_the_latest_observation() {
    let (_home, mut store) = open();
    let name = "x".repeat(64);
    let seen = LaneId::new(&name).unwrap();
    let absent = LaneId::new("unknown").unwrap();
    let lane = serde_json::from_value(json!({
        "id":1,"name":name,"project":null,"agent":null,"state":"running","tries":0,
        "waits_on":[],"wait_reason":null,"hold_until":null,"last_output_secs":null,
        "tree":null,"stuck":false,"last_commit":null,"verdict":null,"stale_since":null
    }))
    .unwrap();
    store.record_observations(&[lane], 100).unwrap();
    let id = store.send(message("build", seen.as_str()), 102).unwrap();
    assert!(store.message(id, &seen, 103).unwrap().unwrap().bound);
    let id = store.send(message("build", absent.as_str()), 102).unwrap();
    assert!(!store.message(id, &absent, 103).unwrap().unwrap().bound);
    for bad in ["bad/name", "a b", "UPPER", ""] {
        assert!(LaneId::new(bad).is_err());
    }
    assert!(LaneId::new("a".repeat(65)).is_err());
}

#[test]
fn old_pending_records_keep_their_message_and_recipient() {
    let home = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let path = home.path().join("fleet.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    for migration in [
        include_str!("../migrations/001-audit.sql"),
        include_str!("../migrations/002-mailbox.sql"),
        include_str!("../migrations/003-observations.sql"),
        include_str!("../migrations/004-sessions.sql"),
        include_str!("../migrations/005-holds.sql"),
    ] {
        db.execute_batch(migration).unwrap();
    }
    let id = "0123456789abcdef0123456789abcdef";
    let record = json!({
        "schema":1,"id":id,"thread":id,"kind":"notice","from":"build","to":"operator",
        "body":{"value":"old fixture","untrusted":true},"created_at":100,"ttl_secs":90,
        "acked_at":null
    });
    db.execute(
        "INSERT INTO messages VALUES (?1,'operator',?2,1,100,190,'pending',0,NULL,NULL)",
        rusqlite::params![id, serde_json::to_vec(&record).unwrap()],
    )
    .unwrap();
    db.pragma_update(None, "user_version", 5).unwrap();
    drop(db);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut store = Store::open(home.path(), StoreSettings::default()).unwrap();
    let recipient = LaneId::new("operator").unwrap();
    let rows = store.deliver_inbox(&recipient, 102, false, 10).unwrap();
    assert_eq!(rows[0].message.id.to_string(), id);
    assert_eq!(rows[0].message.body.as_str(), "old fixture");
    assert!(!rows[0].bound);
    assert!(store.ack(rows[0].message.id, &recipient, 103).unwrap());
    assert_eq!(store.verify_chain().unwrap(), 2);
}

#[test]
fn deferred_messages_on_paused_thread_never_expire_active_inbox() {
    let (_home, mut store) = open();
    let limits = MailboxLimits {
        inbox_max: positive(2),
        loop_messages: positive(2),
        loop_minutes: positive(1),
        ..Default::default()
    };
    let recipient = LaneId::new("operator").unwrap();
    let active_1 = store
        .send_with_limits(message("good", "operator"), 100, limits)
        .unwrap();
    let active_2 = store
        .send_with_limits(message("good", "operator"), 101, limits)
        .unwrap();

    // Fill the thread activity window between operator and noisy so subsequent
    // sends from noisy to operator pause the thread and become deferred.
    store
        .send_with_limits(message("operator", "noisy"), 102, limits)
        .unwrap();
    store
        .send_with_limits(message("operator", "noisy"), 103, limits)
        .unwrap();

    let mut deferred_ids = Vec::new();
    for at in 104..109 {
        deferred_ids.push(
            store
                .send_with_limits(message("noisy", "operator"), at, limits)
                .unwrap(),
        );
    }

    let pending = store.list_inbox(&recipient, 109, false, 10).unwrap();
    let pending_ids: Vec<_> = pending.iter().map(|row| row.message.id).collect();
    assert_eq!(pending_ids.len(), 2);
    assert!(pending_ids.contains(&active_1));
    assert!(pending_ids.contains(&active_2));
    assert_eq!(
        store
            .message(active_1, &recipient, 109)
            .unwrap()
            .unwrap()
            .state,
        DeliveryState::Pending
    );
    assert_eq!(
        store
            .message(active_2, &recipient, 109)
            .unwrap()
            .unwrap()
            .state,
        DeliveryState::Pending
    );

    // Resuming releases only the deferred messages retained under the deferred cap.
    let paused = store.threads(Some(&recipient)).unwrap();
    assert_eq!(paused.len(), 1);
    assert!(store.resume_thread(paused[0].id, 110).unwrap());
    let pending_after_resume = store.list_inbox(&recipient, 111, false, 10).unwrap();
    let active_after: Vec<_> = pending_after_resume
        .iter()
        .map(|row| row.message.id)
        .collect();
    assert!(active_after.contains(&active_1));
    assert!(active_after.contains(&active_2));
    let retained_deferred = deferred_ids
        .iter()
        .filter(|id| active_after.contains(id))
        .count();
    assert_eq!(retained_deferred, 2);
    assert!(active_after.contains(&deferred_ids[3]));
    assert!(active_after.contains(&deferred_ids[4]));
}
