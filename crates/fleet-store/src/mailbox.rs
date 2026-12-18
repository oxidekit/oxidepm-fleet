use std::collections::BTreeSet;

use fleet_types::{
    AuditData, AuditKind, Label, LaneId, MaskedLabel, Message, MessageId, MessageKind, MessageTtl,
    Text, Version,
};
use rusqlite::{params, Connection, Row, Transaction, TransactionBehavior};
use serde::Serialize;

use crate::{
    audit, mailbox_limits, sessions, LaneEvent, MailboxLimits, Result, Store, StoreError,
    ThreadState,
};

const MAX_BATCH: usize = 128;
const RETRY_SECS: u64 = 120;

#[derive(Debug)]
pub struct SendMessage<T = Label> {
    pub from: Label,
    pub to: T,
    pub kind: MessageKind,
    pub body: Text<4096>,
    pub thread: Option<MessageId>,
    pub ttl_secs: Option<MessageTtl>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Pending,
    Delivered,
    Acknowledged,
    Expired,
}

#[derive(Clone, Debug, Serialize)]
pub struct Delivery {
    pub message: Message,
    pub state: DeliveryState,
    pub retries: u8,
    pub delivered_at: Option<u64>,
    pub bound: bool,
    pub expires_at: u64,
    pub sender_host: Option<Label>,
    pub sender_account: MaskedLabel,
}

pub struct ThreadHistory {
    pub messages: Vec<Delivery>,
    pub lane_events: Vec<LaneEvent>,
}

const COLUMNS: &str =
    "id, recipient, payload, untrusted, created_at, expires_at, state, retries, delivered_at, acked_at, bound, sender_host, sender_account";

impl Store {
    pub fn send(&mut self, input: SendMessage<impl Into<LaneId>>, now: u64) -> Result<MessageId> {
        self.send_with_limits(input, now, MailboxLimits::default())
    }

    pub fn send_with_limits(
        &mut self,
        input: SendMessage<impl Into<LaneId>>,
        now: u64,
        limits: MailboxLimits,
    ) -> Result<MessageId> {
        self.send_and_record(input, now, limits, |_| Ok(()))
    }

    pub(super) fn send_and_record(
        &mut self,
        input: SendMessage<impl Into<LaneId>>,
        now: u64,
        limits: MailboxLimits,
        record: impl FnOnce(&Transaction<'_>) -> Result<()>,
    ) -> Result<MessageId> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| StoreError::MessageId)?;
        let id = MessageId::new(random);
        let ttl = input.ttl_secs.unwrap_or(MessageTtl::DEFAULT);
        let expires_at = now
            .checked_add(u64::from(u32::from(ttl)))
            .ok_or(StoreError::InvalidRecord)?;
        let recipient = input.to.into();
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !mailbox_limits::consume(&tx, &input.from, now, limits)? {
            tx.commit()?;
            return Err(StoreError::MailboxRateLimited(input.from));
        }
        let (thread, deferred) =
            mailbox_limits::thread(&tx, &input.from, &recipient, id, now, limits)?;
        let bound: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM observations WHERE name=?1)",
            [recipient.as_ref()],
            |row| row.get(0),
        )?;
        let message = Message {
            schema: Version,
            id,
            thread: input.thread.unwrap_or(thread),
            kind: input.kind,
            from: input.from,
            to: recipient,
            body: input.body,
            created_at: now,
            ttl_secs: ttl,
            acked_at: None,
        };
        let (sender_host, sender_account) =
            match sessions::sender_identity(&tx, &message.from, now)? {
                Some((host, account)) => (Some(host), Some(account)),
                None => (None, None),
            };
        let payload = serde_json::to_vec(&message).map_err(|_| StoreError::InvalidRecord)?;
        tx.execute(
            "INSERT INTO messages
                (id, recipient, payload, untrusted, created_at, expires_at, state, retries, bound,
                 deferred, pair_id, sender_host, sender_account)
             VALUES (?1, ?2, ?3, 1, ?4, ?5, 'pending', 0, ?6, ?7, ?8, ?9, ?10)",
            params![
                id.to_string(),
                message.to.as_str(),
                payload,
                now,
                expires_at,
                bound,
                deferred,
                thread.to_string(),
                sender_host.as_ref().map(Label::as_str),
                sender_account.as_ref().map(MaskedLabel::as_str)
            ],
        )?;
        log(&tx, &message, &message.from, AuditKind::MessageSent, now)?;
        mailbox_limits::enforce_inbox(&tx, &message.to, now, limits, deferred)?;
        record(&tx)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn active_inbox(&self, recipient: &LaneId, now: u64) -> Result<Vec<Delivery>> {
        select(
            &self.connection,
            "recipient=?1 AND deferred=0 AND created_at<=?2 AND expires_at>?2
             AND state IN ('pending','delivered')",
            "created_at DESC, id",
            params![recipient.as_str(), now, MAX_BATCH],
        )
    }

    pub fn thread_directory(&self, now: u64) -> Result<Vec<ThreadState>> {
        let tx = self.connection.unchecked_transaction()?;
        let rows = select(
            &tx,
            "id IN (
                SELECT id FROM (
                    SELECT id, row_number() OVER (
                        PARTITION BY json_extract(CAST(payload AS TEXT), '$.thread')
                        ORDER BY created_at DESC, id
                    ) AS position
                    FROM messages WHERE deferred=0 AND created_at<=?1
                ) WHERE position=1
             )",
            "created_at DESC, id",
            params![now, MAX_BATCH],
        )?;
        let mut threads = Vec::with_capacity(rows.len());
        for row in rows {
            let id = row.message.thread;
            let thread = match mailbox_limits::thread_by_id(&tx, id)? {
                Some(thread) => thread,
                None => {
                    let mut participants = [row.message.from.into(), row.message.to];
                    participants.sort_unstable();
                    let [first, second] = participants;
                    ThreadState {
                        id,
                        first,
                        second,
                        paused_at: None,
                    }
                }
            };
            threads.push(thread);
        }
        tx.commit()?;
        Ok(threads)
    }

    pub fn thread_history(&self, thread: MessageId, now: u64) -> Result<Option<ThreadHistory>> {
        let tx = self.connection.unchecked_transaction()?;
        let mut messages = select(
            &tx,
            "deferred=0 AND json_extract(CAST(payload AS TEXT), '$.thread')=?1 AND created_at<=?2",
            "created_at DESC, id",
            params![thread.to_string(), now, MAX_BATCH],
        )?;
        let Some(oldest) = messages.last().map(|row| row.message.created_at) else {
            return Ok(None);
        };
        let mut lanes = BTreeSet::new();
        for row in &mut messages {
            if row.state != DeliveryState::Acknowledged && now >= row.expires_at {
                row.state = DeliveryState::Expired;
            }
            lanes.insert(row.message.from.as_str());
            lanes.insert(row.message.to.as_str());
        }
        let lane_events = audit::lane_events(&tx, &lanes, oldest, now)?;
        tx.commit()?;
        Ok(Some(ThreadHistory {
            messages,
            lane_events,
        }))
    }

    pub fn list_inbox(
        &self,
        recipient: &impl AsRef<str>,
        now: u64,
        include_history: bool,
        limit: usize,
    ) -> Result<Vec<Delivery>> {
        list(&self.connection, recipient, now, include_history, limit)
    }

    pub fn deliver_inbox(
        &mut self,
        recipient: &impl AsRef<str>,
        now: u64,
        include_history: bool,
        limit: usize,
    ) -> Result<Vec<Delivery>> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now, Some(recipient.as_ref()))?;
        retry(&tx, now, Some(recipient.as_ref()))?;
        let mut rows = list(&tx, recipient, now, include_history, limit)?;
        for row in &mut rows {
            if row.state == DeliveryState::Pending && row.message.created_at <= now {
                tx.execute(
                    "UPDATE messages SET state = 'delivered', delivered_at = ?1 WHERE id = ?2",
                    params![now, row.message.id.to_string()],
                )?;
                log(
                    &tx,
                    &row.message,
                    &mailbox_actor(recipient.as_ref()),
                    AuditKind::MessageDelivered,
                    now,
                )?;
                row.state = DeliveryState::Delivered;
                row.delivered_at = Some(now);
            }
        }
        tx.commit()?;
        Ok(rows)
    }

    pub fn message(
        &self,
        id: MessageId,
        recipient: &impl AsRef<str>,
        now: u64,
    ) -> Result<Option<Delivery>> {
        Ok(find(&self.connection, id, recipient)?.filter(|row| {
            row.state == DeliveryState::Acknowledged
                || (row.state != DeliveryState::Expired && now < row.expires_at)
        }))
    }

    pub fn ack(&mut self, id: MessageId, recipient: &impl AsRef<str>, now: u64) -> Result<bool> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = find(&tx, id, recipient)?.ok_or(StoreError::MessageUnavailable)?;
        if row.state == DeliveryState::Acknowledged {
            return Ok(false);
        }
        if row.state == DeliveryState::Expired
            || now >= row.expires_at
            || now < row.message.created_at
        {
            return Err(StoreError::MessageUnavailable);
        }
        tx.execute(
            "UPDATE messages SET state = 'acknowledged', acked_at = ?1 WHERE id = ?2",
            params![now, id.to_string()],
        )?;
        log(
            &tx,
            &row.message,
            &mailbox_actor(recipient.as_ref()),
            AuditKind::MessageAcknowledged,
            now,
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn retry_due(&mut self, now: u64) -> Result<usize> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changes = retry(&tx, now, None)?;
        tx.commit()?;
        Ok(changes)
    }

    pub fn expire(&mut self, now: u64) -> Result<usize> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changes = expire(&tx, now, None)?;
        tx.commit()?;
        Ok(changes)
    }
}

fn decode(row: &Row<'_>) -> Result<Delivery> {
    let value = row
        .get_ref(2)?
        .as_blob()
        .map_err(|_| StoreError::InvalidRecord)?;
    if value.len() > 32_768 || row.get::<_, u8>(3)? != 1 {
        return Err(StoreError::InvalidRecord);
    }
    let mut message: Message =
        serde_json::from_slice(value).map_err(|_| StoreError::InvalidRecord)?;
    let id: String = row.get(0)?;
    let recipient: String = row.get(1)?;
    let created_at: u64 = row.get(4)?;
    let expires_at: u64 = row.get(5)?;
    if message.id.to_string() != id
        || message.to.as_str() != recipient
        || message.created_at != created_at
        || created_at.checked_add(u64::from(u32::from(message.ttl_secs))) != Some(expires_at)
        || message.acked_at.is_some()
    {
        return Err(StoreError::InvalidRecord);
    }
    let state = match row.get::<_, String>(6)?.as_str() {
        "pending" => DeliveryState::Pending,
        "delivered" => DeliveryState::Delivered,
        "acknowledged" => DeliveryState::Acknowledged,
        "expired" => DeliveryState::Expired,
        _ => return Err(StoreError::InvalidRecord),
    };
    let retries = row.get::<_, u8>(7)?;
    let delivered_at = row.get::<_, Option<u64>>(8)?;
    message.acked_at = row.get(9)?;
    if retries > 3
        || delivered_at.is_some_and(|at| !(created_at..expires_at).contains(&at))
        || message
            .acked_at
            .is_some_and(|at| !(created_at..expires_at).contains(&at))
        || (state == DeliveryState::Acknowledged) != message.acked_at.is_some()
        || (state == DeliveryState::Delivered && delivered_at.is_none())
    {
        return Err(StoreError::InvalidRecord);
    }
    let sender_host = row
        .get::<_, Option<String>>(11)?
        .map(Label::new)
        .transpose()
        .map_err(|_| StoreError::InvalidRecord)?;
    let sender_account = row
        .get::<_, Option<String>>(12)?
        .map(MaskedLabel::try_from)
        .transpose()
        .map_err(|_| StoreError::InvalidRecord)?
        .unwrap_or_else(MaskedLabel::unknown);
    Ok(Delivery {
        message,
        state,
        retries,
        delivered_at,
        bound: row.get(10)?,
        expires_at,
        sender_host,
        sender_account,
    })
}

pub(super) fn find(
    db: &Connection,
    id: MessageId,
    recipient: &impl AsRef<str>,
) -> Result<Option<Delivery>> {
    let query =
        format!("SELECT {COLUMNS} FROM messages WHERE id = ?1 AND recipient = ?2 AND deferred = 0");
    let mut statement = db.prepare(&query)?;
    let mut rows = statement.query(params![id.to_string(), recipient.as_ref()])?;
    rows.next()?.map(decode).transpose()
}

fn list(
    db: &Connection,
    recipient: &impl AsRef<str>,
    now: u64,
    include_history: bool,
    limit: usize,
) -> Result<Vec<Delivery>> {
    let mut rows = select(
        db,
        "recipient = ?1 AND deferred = 0 AND (?2 OR (state = 'pending' AND created_at <= ?3 AND expires_at > ?3))",
        "created_at DESC, id",
        params![
            recipient.as_ref(),
            include_history,
            now,
            limit.min(MAX_BATCH)
        ],
    )?;
    for row in &mut rows {
        if row.state != DeliveryState::Acknowledged && now >= row.expires_at {
            row.state = DeliveryState::Expired;
        }
    }
    Ok(rows)
}

fn retry(tx: &Transaction<'_>, now: u64, recipient: Option<&str>) -> Result<usize> {
    let Some(due) = now.checked_sub(RETRY_SECS) else {
        return Ok(0);
    };
    let rows = select(
        tx,
        "(?1 IS NULL OR recipient = ?1) AND state = 'delivered' AND retries < 3
         AND delivered_at <= ?2 AND expires_at > ?3",
        "delivered_at, id",
        params![recipient, due, now, MAX_BATCH],
    )?;
    let actor = Label::new("fleet").expect("valid local service label");
    for row in &rows {
        tx.execute(
            "UPDATE messages SET state = 'pending', retries = retries + 1 WHERE id = ?1",
            [row.message.id.to_string()],
        )?;
        log(tx, &row.message, &actor, AuditKind::MessageRetried, now)?;
    }
    Ok(rows.len())
}

fn expire(tx: &Transaction<'_>, now: u64, recipient: Option<&str>) -> Result<usize> {
    let rows = select(
        tx,
        "(?1 IS NULL OR recipient = ?1) AND state IN ('pending', 'delivered') AND expires_at <= ?2",
        "expires_at, id",
        params![recipient, now, MAX_BATCH],
    )?;
    let actor = Label::new("fleet").expect("valid local service label");
    for row in &rows {
        tx.execute(
            "UPDATE messages SET state = 'expired' WHERE id = ?1",
            [row.message.id.to_string()],
        )?;
        log(tx, &row.message, &actor, AuditKind::MessageExpired, now)?;
    }
    Ok(rows.len())
}

fn select(
    db: &Connection,
    condition: &str,
    order: &str,
    values: impl rusqlite::Params,
) -> Result<Vec<Delivery>> {
    let query =
        format!("SELECT {COLUMNS} FROM messages WHERE {condition} ORDER BY {order} LIMIT ?");
    let mut statement = db.prepare(&query)?;
    let mut rows = statement.query(values)?;
    let mut messages = Vec::new();
    while let Some(row) = rows.next()? {
        messages.push(decode(row)?);
    }
    Ok(messages)
}

fn log(
    tx: &Transaction<'_>,
    message: &Message,
    actor: &Label,
    kind: AuditKind,
    at: u64,
) -> Result<()> {
    audit::append(
        tx,
        at,
        actor.clone(),
        kind,
        Label::new(message.id.to_string()).map_err(|_| StoreError::InvalidRecord)?,
        AuditData::Mailbox {
            from: message.from.clone(),
            to: message.to.clone(),
            body_bytes: message.body.as_str().len() as u32,
        },
    )?;
    Ok(())
}

fn mailbox_actor(recipient: &str) -> Label {
    Label::new(recipient).unwrap_or_else(|_| mailbox_limits::service_label())
}
