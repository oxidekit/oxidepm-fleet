use std::os::unix::fs::PermissionsExt;

use fleet_store::{DeliveryState, SendMessage, Store, StoreError, StoreSettings};
use fleet_types::{Label, MessageKind, Text};
use rusqlite::Connection;

fn fixture_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

#[test]
fn opens_an_existing_audit_database_and_applies_the_mailbox_migration() {
    let root = fixture_dir();
    let database = root.path().join("fleet.sqlite3");
    let old = Connection::open(&database).unwrap();
    old.execute_batch(include_str!("../migrations/001-audit.sql"))
        .unwrap();
    old.pragma_update(None, "user_version", 1).unwrap();
    drop(old);
    std::fs::set_permissions(&database, std::fs::Permissions::from_mode(0o600)).unwrap();

    let mut store = Store::open(root.path(), StoreSettings::default()).unwrap();
    let id = store.send(send("Ready."), 1).unwrap();
    assert!(store.message(id, &label("operator"), 2).unwrap().is_some());
    assert_eq!(store.verify_chain().unwrap(), 1);
}

fn label(value: &str) -> Label {
    Label::new(value).unwrap()
}

fn send(body: &str) -> SendMessage {
    SendMessage {
        from: label("build"),
        to: label("operator"),
        kind: MessageKind::Notice,
        body: Text::from_terminal_input(body).unwrap(),
        thread: None,
        ttl_secs: None,
    }
}

#[test]
fn delivery_and_acknowledgment_survive_restart() {
    let root = fixture_dir();
    let recipient = label("operator");
    let mut store = Store::open(root.path(), StoreSettings::default()).unwrap();
    let id = store.send(send("The sample is ready."), 100).unwrap();
    assert!(store
        .list_inbox(&label("other"), 100, false, 10)
        .unwrap()
        .is_empty());
    let rows = store.deliver_inbox(&recipient, 101, false, 10).unwrap();
    assert_eq!(rows[0].message.id, id);
    assert_eq!(rows[0].state, DeliveryState::Delivered);
    assert!(store
        .deliver_inbox(&recipient, 102, false, 10)
        .unwrap()
        .is_empty());
    drop(store);

    let mut store = Store::open(root.path(), StoreSettings::default()).unwrap();
    assert!(matches!(
        store.ack(id, &label("other"), 103),
        Err(StoreError::MessageUnavailable)
    ));
    assert!(store.ack(id, &recipient, 104).unwrap());
    assert!(!store.ack(id, &recipient, 105).unwrap());
    let message = store.message(id, &recipient, 105).unwrap().unwrap();
    assert_eq!(message.state, DeliveryState::Acknowledged);
    assert_eq!(message.message.acked_at, Some(104));
    assert_eq!(store.verify_chain().unwrap(), 3);
}

#[test]
fn retries_stop_at_three_and_ttl_hides_pending_messages() {
    let root = fixture_dir();
    let recipient = label("operator");
    let mut store = Store::open(root.path(), StoreSettings::default()).unwrap();
    let id = store.send(send("Waiting."), 0).unwrap();
    assert_eq!(
        store.deliver_inbox(&recipient, 1, false, 10).unwrap().len(),
        1
    );
    assert_eq!(store.retry_due(120).unwrap(), 0);
    assert_eq!(store.retry_due(121).unwrap(), 1);

    for (index, now) in [121, 241, 361].into_iter().enumerate() {
        let rows = store.deliver_inbox(&recipient, now, false, 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].retries as usize, index + 1);
    }
    assert_eq!(store.retry_due(481).unwrap(), 0);

    let pending = store.send(send("Still queued."), 0).unwrap();
    assert!(store
        .list_inbox(&recipient, 86_400, false, 10)
        .unwrap()
        .is_empty());
    assert_eq!(store.expire(86_400).unwrap(), 2);
    assert_eq!(store.expire(86_401).unwrap(), 0);
    assert!(store.message(id, &recipient, 86_401).unwrap().is_none());
    let rows = store.list_inbox(&recipient, 86_401, true, 10).unwrap();
    assert!(rows
        .iter()
        .any(|row| row.message.id == pending && row.state == DeliveryState::Expired));
}

#[test]
fn message_audit_uses_only_labels_ids_and_body_size() {
    let root = fixture_dir();
    let mut store = Store::open(root.path(), StoreSettings::default()).unwrap();
    let sentinel = "The fixture line stays inside the mailbox.";
    let id = store.send(send(sentinel), 100).unwrap();
    let rows = store.audit_entries(10).unwrap();
    let record = serde_json::to_string(&rows[0]).unwrap();
    assert!(record.contains(&id.to_string()));
    assert!(record.contains(&format!("\"body_bytes\":{}", sentinel.len())));
    assert!(!record.contains(sentinel));
}

#[test]
fn audit_failure_rolls_back_mailbox_writes() {
    let root = fixture_dir();
    let recipient = label("operator");
    let mut store = Store::open(root.path(), StoreSettings::default()).unwrap();
    let id = store.send(send("Existing record"), 100).unwrap();
    let sqlite = Connection::open(root.path().join("fleet.sqlite3")).unwrap();
    sqlite
        .execute_batch(
            "CREATE TRIGGER fixture_audit_failure BEFORE INSERT ON audit
         BEGIN SELECT RAISE(ABORT, 'fixture audit failure'); END;",
        )
        .unwrap();
    assert!(store.send(send("Rejected record"), 101).is_err());
    assert!(store.deliver_inbox(&recipient, 101, false, 10).is_err());
    let rows = store.list_inbox(&recipient, 111, false, 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].message.id, id);
    assert_eq!(rows[0].state, DeliveryState::Pending);
    assert_eq!(store.verify_chain().unwrap(), 1);
}
