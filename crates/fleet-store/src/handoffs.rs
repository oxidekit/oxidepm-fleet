use fleet_types::{
    AuditData, AuditHash, AuditKind, Label, LaneId, MessageId, MessageKind, MessageTtl, Text,
};
use rusqlite::{params, OptionalExtension, Transaction, TransactionBehavior};

use crate::{audit, MailboxLimits, Result, SendMessage, Store, StoreError};

pub struct HandoffRecord {
    pub nonce: MessageId,
    pub peer: Label,
    pub digest: AuditHash,
    pub expires_at: u64,
    pub envelope: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffState {
    Offered,
    Received,
    Requested,
    Granted,
    Revoked,
}

impl HandoffState {
    fn name(self) -> &'static str {
        match self {
            Self::Offered => "offered",
            Self::Received => "received",
            Self::Requested => "requested",
            Self::Granted => "granted",
            Self::Revoked => "revoked",
        }
    }

    fn parse(value: &str) -> Result<Self> {
        match value {
            "offered" => Ok(Self::Offered),
            "received" => Ok(Self::Received),
            "requested" => Ok(Self::Requested),
            "granted" => Ok(Self::Granted),
            "revoked" => Ok(Self::Revoked),
            _ => Err(StoreError::InvalidRecord),
        }
    }
}

pub struct StoredHandoff {
    pub record: HandoffRecord,
    pub state: HandoffState,
    pub updated_at: u64,
    pub approval_id: Option<String>,
}

pub enum HandoffChange<'a> {
    Request(&'a str),
    Grant,
    Revoke,
}

impl Store {
    pub fn record_handoff_offer(&mut self, offer: &HandoffRecord, now: u64) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        insert(
            &tx,
            offer,
            now,
            HandoffState::Offered,
            AuditKind::HandoffOffered,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn receive_handoff(
        &mut self,
        offer: &HandoffRecord,
        recipient: LaneId,
        now: u64,
        limits: MailboxLimits,
    ) -> Result<()> {
        let remaining = offer
            .expires_at
            .checked_sub(now)
            .and_then(|seconds| u32::try_from(seconds).ok())
            .and_then(|seconds| MessageTtl::try_from(seconds).ok())
            .ok_or(StoreError::HandoffUnavailable)?;
        let envelope =
            std::str::from_utf8(&offer.envelope).map_err(|_| StoreError::InvalidRecord)?;
        let message = SendMessage {
            from: offer.peer.clone(),
            to: recipient,
            kind: MessageKind::HandoffOffer,
            body: Text::new(envelope.trim_end_matches('\n'))
                .map_err(|_| StoreError::InvalidRecord)?,
            thread: None,
            ttl_secs: Some(remaining),
        };
        self.send_and_record(message, now, limits, |tx| {
            insert(
                tx,
                offer,
                now,
                HandoffState::Received,
                AuditKind::HandoffReceived,
            )
        })?;
        Ok(())
    }

    pub fn handoff(&self, nonce: MessageId) -> Result<StoredHandoff> {
        read(&self.connection, nonce)
    }

    pub fn change_handoff(
        &mut self,
        nonce: MessageId,
        now: u64,
        change: HandoffChange<'_>,
    ) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = read(&tx, nonce)?;
        if now < row.updated_at && !matches!(change, HandoffChange::Revoke) {
            return Err(StoreError::HandoffUnavailable);
        }
        let now = now.max(row.updated_at);
        let active = now < row.record.expires_at;
        let (state, approval, kind) = match (change, row.state) {
            (HandoffChange::Request(id), HandoffState::Received) if active => (
                HandoffState::Requested,
                Some(id),
                AuditKind::HandoffRequested,
            ),
            (HandoffChange::Grant, HandoffState::Requested) if active => (
                HandoffState::Granted,
                row.approval_id.as_deref(),
                AuditKind::HandoffGranted,
            ),
            (
                HandoffChange::Revoke,
                HandoffState::Received | HandoffState::Requested | HandoffState::Granted,
            ) => (
                HandoffState::Revoked,
                row.approval_id.as_deref(),
                AuditKind::HandoffRevoked,
            ),
            _ => return Err(StoreError::HandoffUnavailable),
        };
        tx.execute(
            "UPDATE handoffs SET state=?1, updated_at=?2, approval_id=?3 WHERE nonce=?4",
            params![state.name(), now, approval, nonce.to_string()],
        )?;
        event(&tx, &row.record, kind, now)?;
        tx.commit()?;
        Ok(())
    }
}

fn read(db: &rusqlite::Connection, nonce: MessageId) -> Result<StoredHandoff> {
    let (peer, envelope, digest, expires_at, updated_at, state, approval_id) = db.query_row(
        "SELECT peer,envelope,digest,expires_at,updated_at,state,approval_id FROM handoffs WHERE nonce=?1",
        [nonce.to_string()],
        |row| Ok((
            row.get::<_, String>(0)?, row.get(1)?, row.get::<_, String>(2)?,
            row.get(3)?, row.get(4)?, row.get::<_, String>(5)?, row.get(6)?,
        )),
    ).optional()?.ok_or(StoreError::HandoffUnavailable)?;
    Ok(StoredHandoff {
        record: HandoffRecord {
            nonce,
            peer: peer.parse().map_err(|_| StoreError::InvalidRecord)?,
            digest: digest.parse().map_err(|_| StoreError::InvalidRecord)?,
            expires_at,
            envelope,
        },
        state: HandoffState::parse(&state)?,
        updated_at,
        approval_id,
    })
}

fn insert(
    tx: &Transaction<'_>,
    offer: &HandoffRecord,
    now: u64,
    state: HandoffState,
    kind: AuditKind,
) -> Result<()> {
    if offer.expires_at <= now {
        return Err(StoreError::HandoffUnavailable);
    }
    let inserted = tx.execute(
        "INSERT INTO handoffs VALUES (?1,?2,?3,?4,?5,?6,?7,NULL) ON CONFLICT(nonce) DO NOTHING",
        params![
            offer.nonce.to_string(),
            offer.peer.as_str(),
            offer.envelope,
            offer.digest.to_string(),
            offer.expires_at,
            now,
            state.name(),
        ],
    )?;
    if inserted != 1 {
        return Err(StoreError::HandoffUnavailable);
    }
    event(tx, offer, kind, now)
}

fn event(tx: &Transaction<'_>, offer: &HandoffRecord, kind: AuditKind, now: u64) -> Result<()> {
    audit::append(
        tx,
        now,
        Label::new("fleet").expect("valid label"),
        kind,
        Label::new(offer.nonce.to_string()).expect("valid identifier"),
        AuditData::Handoff {
            peer: offer.peer.clone(),
            digest: offer.digest,
        },
    )?;
    Ok(())
}
