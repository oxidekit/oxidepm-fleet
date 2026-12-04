use fleet_types::{Hex, Label, LaneId, MessageId};
use rusqlite::{params, TransactionBehavior};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{mailbox, DeliveryState, Result, Store, StoreError};

const UNAVAILABLE: &str = "relay adapter not available";

#[derive(Debug, Serialize)]
pub struct RecordedRelay {
    pub message_id: MessageId,
    pub target: Label,
    pub peer: Label,
    pub body_bytes: usize,
    pub sha256: Hex<32>,
    pub status: &'static str,
    pub requested_at: u64,
}

impl Store {
    pub fn record_relay_request(
        &mut self,
        id: MessageId,
        recipient: &LaneId,
        target: Label,
        peer: Label,
        now: u64,
    ) -> Result<RecordedRelay> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = mailbox::find(&tx, id, recipient)?
            .filter(|row| {
                matches!(row.state, DeliveryState::Pending | DeliveryState::Delivered)
                    && (row.message.created_at..row.expires_at).contains(&now)
            })
            .ok_or(StoreError::MessageUnavailable)?;
        let body = row.message.body.as_str().as_bytes();
        let digest = Hex::new(Sha256::digest(body).into());
        let key = id.to_string();
        tx.execute(
            "INSERT INTO relay_requests VALUES (?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(message_id,target,peer) DO NOTHING",
            params![
                key,
                target.as_str(),
                peer.as_str(),
                body.len(),
                digest.as_bytes().as_slice(),
                UNAVAILABLE,
                now
            ],
        )?;
        let requested_at = tx.query_row(
            "SELECT requested_at FROM relay_requests WHERE message_id=?1 AND target=?2 AND peer=?3",
            params![key, target.as_str(), peer.as_str()],
            |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(RecordedRelay {
            message_id: id,
            target,
            peer,
            body_bytes: body.len(),
            sha256: digest,
            status: UNAVAILABLE,
            requested_at,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{SendMessage, StoreSettings};
    use fleet_types::{MessageKind, Text};

    use super::*;

    #[test]
    fn relay_storage_is_metadata_only_and_idempotent_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("fleet");
        let mut store = Store::open(&home, StoreSettings::default()).unwrap();
        let recipient: LaneId = "peer".parse().unwrap();
        let id = store
            .send(
                SendMessage {
                    from: "runner".parse().unwrap(),
                    to: recipient.clone(),
                    kind: MessageKind::Notice,
                    body: Text::new("abc").unwrap(),
                    thread: None,
                    ttl_secs: None,
                },
                10,
            )
            .unwrap();
        let target: Label = "workbench".parse().unwrap();
        let peer: Label = "room".parse().unwrap();
        store
            .record_relay_request(id, &recipient, target.clone(), peer.clone(), 20)
            .unwrap();
        drop(store);

        let mut store = Store::open(&home, StoreSettings::default()).unwrap();
        let request = store
            .record_relay_request(id, &recipient, target, peer, 30)
            .unwrap();
        let fields = store.connection.query_row(
            "SELECT target, peer, body_bytes, lower(hex(sha256)), status, requested_at FROM relay_requests",
            [],
            |row| Ok((
                row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, u32>(2)?,
                row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, u64>(5)?,
            )),
        ).unwrap();
        assert_eq!(fields.0, "workbench");
        assert_eq!(fields.1, "room");
        assert_eq!(fields.2, 3);
        assert_eq!(
            fields.3,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(fields.4, "relay adapter not available");
        assert_eq!(fields.5, 20);
        assert_eq!(request.requested_at, 20);
        assert_eq!(
            store
                .connection
                .query_row("SELECT count(*) FROM relay_requests", [], |row| row
                    .get::<_, u64>(0),)
                .unwrap(),
            1
        );
    }
}
