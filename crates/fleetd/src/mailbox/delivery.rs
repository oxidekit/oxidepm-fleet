use std::io;
use std::path::Path;

use fleet_store::{private::PrivateDir, RecordedRelay, Store, StoreError};
use fleet_types::{Label, LaneId, MessageId};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum DeliveryError {
    #[error("could not update the private inbox file")]
    File(#[from] io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("could not encode the inbox file")]
    Encode(#[from] serde_json::Error),
}

pub fn publish_inbox(root: &Path, store: &Store, recipient: &LaneId) -> Result<(), DeliveryError> {
    let home = PrivateDir::open(root)?;
    let inbox = PrivateDir::create(&home.path().join("inbox"))?;
    let _lock = inbox.lock(&format!(".{recipient}.lock"))?;
    let now = crate::unix_now().map_err(io::Error::other)?;
    let messages = store.active_inbox(recipient, now)?;
    let mut bytes = serde_json::to_vec(&json!({
        "version": 1,
        "recipient": recipient,
        "sampled_at": now,
        "messages": messages,
    }))?;
    bytes.push(b'\n');
    inbox.replace(&format!("{recipient}.json"), &bytes)?;
    Ok(())
}

pub fn record_relay(
    store: &mut Store,
    id: MessageId,
    recipient: &LaneId,
    target: Label,
    peer: Label,
    now: u64,
) -> Result<RecordedRelay, StoreError> {
    store.record_relay_request(id, recipient, target, peer, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_store::{SendMessage, StoreSettings};
    use fleet_types::{MessageKind, Text};

    #[test]
    fn a_relay_request_leaves_the_message_in_the_inbox() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("fleet");
        let mut store = Store::open(&home, StoreSettings::default()).unwrap();
        let recipient: LaneId = "operator".parse().unwrap();
        let id = store
            .send(
                SendMessage {
                    from: "runner".parse().unwrap(),
                    to: recipient.clone(),
                    kind: MessageKind::Notice,
                    body: Text::new("Fixture update").unwrap(),
                    thread: None,
                    ttl_secs: None,
                },
                10,
            )
            .unwrap();
        let request = record_relay(
            &mut store,
            id,
            &recipient,
            "seat".parse().unwrap(),
            "local".parse().unwrap(),
            20,
        )
        .unwrap();
        assert_eq!(request.status, "relay adapter not available");
        assert_eq!(request.body_bytes, 14);
        assert_eq!(
            store.active_inbox(&recipient, 20).unwrap()[0].message.id,
            id
        );
        assert!(store
            .message(id, &recipient, 20)
            .unwrap()
            .unwrap()
            .delivered_at
            .is_none());
        assert!(!home.join("inbox").exists());
    }
}
