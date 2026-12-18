use std::num::NonZeroU32;

use fleet_types::{AuditData, AuditKind, Label, LaneId, MessageId};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::{audit, Result, Store, StoreError};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MailboxLimits {
    pub per_minute: NonZeroU32,
    pub burst: NonZeroU32,
    pub inbox_max: NonZeroU32,
    pub loop_messages: NonZeroU32,
    pub loop_minutes: NonZeroU32,
}

impl Default for MailboxLimits {
    fn default() -> Self {
        let positive = |value| NonZeroU32::new(value).expect("positive limit");
        Self {
            per_minute: positive(20),
            burst: positive(40),
            inbox_max: positive(500),
            loop_messages: positive(12),
            loop_minutes: positive(10),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ThreadState {
    pub id: MessageId,
    pub first: LaneId,
    pub second: LaneId,
    pub paused_at: Option<u64>,
}

pub(super) fn consume(
    tx: &Transaction<'_>,
    sender: &Label,
    now: u64,
    limits: MailboxLimits,
) -> Result<bool> {
    let cap = u64::from(limits.burst.get()) * 60;
    let (balance, at, denied) = tx
        .query_row(
            "SELECT balance, at, denied FROM mailbox_buckets WHERE sender=?1",
            [sender.as_str()],
            |row| {
                Ok((
                    row.get::<_, u64>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, u64>(2)?,
                ))
            },
        )
        .optional()?
        .unwrap_or((cap, now, 0));
    let now = now.max(at);
    let refilled = balance
        .saturating_add((now - at).saturating_mul(u64::from(limits.per_minute.get())))
        .min(cap);
    let allowed = refilled >= 60;
    let balance = if allowed { refilled - 60 } else { refilled };
    let denied = if allowed {
        0
    } else {
        denied.saturating_add(1).min(i64::MAX as u64)
    };
    tx.execute("INSERT INTO mailbox_buckets VALUES (?1,?2,?3,?4)
        ON CONFLICT(sender) DO UPDATE SET balance=excluded.balance, at=excluded.at, denied=excluded.denied",
        params![sender.as_str(), balance, now, denied])?;
    if !allowed {
        audit::append(
            tx,
            now,
            sender.clone(),
            AuditKind::MessageRateLimited,
            sender.clone(),
            AuditData::Count { count: denied },
        )?;
    }
    Ok(allowed)
}

pub(super) fn thread(
    tx: &Transaction<'_>,
    sender: &Label,
    recipient: &LaneId,
    id: MessageId,
    now: u64,
    limits: MailboxLimits,
) -> Result<(MessageId, bool)> {
    let mut pair = [sender.as_str(), recipient.as_str()];
    pair.sort_unstable();
    tx.execute(
        "INSERT INTO mailbox_threads VALUES (?1,?2,?3,?4,NULL) ON CONFLICT(low,high) DO NOTHING",
        params![id.to_string(), pair[0], pair[1], now],
    )?;
    let (thread, at, paused) = tx.query_row(
        "SELECT id, activity_at, paused_at FROM mailbox_threads WHERE low=?1 AND high=?2",
        pair,
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, u64>(1)?,
                row.get::<_, Option<u64>>(2)?,
            ))
        },
    )?;
    let id = thread.parse().map_err(|_| StoreError::InvalidRecord)?;
    if paused.is_some() {
        return Ok((id, true));
    }
    let now = now.max(at);
    let cutoff = now.checked_sub(u64::from(limits.loop_minutes.get()) * 60);
    if let Some(cutoff) = cutoff {
        tx.execute(
            "DELETE FROM mailbox_activity WHERE thread=?1 AND sent_at<=?2",
            params![thread, cutoff],
        )?;
    }
    tx.execute(
        "INSERT INTO mailbox_activity VALUES (?1,?2)",
        params![thread, now],
    )?;
    let count: u64 = tx.query_row(
        "SELECT count(*) FROM mailbox_activity WHERE thread=?1",
        [&thread],
        |row| row.get(0),
    )?;
    let pause = count > u64::from(limits.loop_messages.get());
    let paused_at = pause.then_some(now);
    tx.execute(
        "UPDATE mailbox_threads SET activity_at=?2, paused_at=?3 WHERE id=?1",
        params![thread, now, paused_at],
    )?;
    if pause {
        audit::append(
            tx,
            now,
            sender.clone(),
            AuditKind::ThreadPaused,
            subject(id)?,
            AuditData::Count { count },
        )?;
    }
    Ok((id, pause))
}

pub(super) fn enforce_inbox(
    tx: &Transaction<'_>,
    recipient: &LaneId,
    now: u64,
    limits: MailboxLimits,
    deferred: bool,
) -> Result<()> {
    let count: u64 = tx.query_row(
        "SELECT count(*) FROM messages WHERE recipient=?1 AND deferred=?2 AND state='pending' AND expires_at>?3",
        params![recipient.as_str(), deferred, now],
        |row| row.get(0),
    )?;
    let excess = count.saturating_sub(u64::from(limits.inbox_max.get()));
    if excess == 0 {
        return Ok(());
    }
    tx.execute(
        "UPDATE messages SET state='expired' WHERE id IN (
        SELECT id FROM messages WHERE recipient=?1 AND deferred=?2 AND state='pending' AND expires_at>?3
        ORDER BY created_at, rowid LIMIT ?4)",
        params![recipient.as_str(), deferred, now, excess],
    )?;
    if deferred {
        return Ok(());
    }
    let previous = tx
        .query_row(
            "SELECT last_at, unreported FROM mailbox_notices WHERE recipient=?1",
            [recipient.as_str()],
            |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)),
        )
        .optional()?;
    let accumulated = excess.saturating_add(previous.map_or(0, |(_, count)| count));
    let notify = previous.is_none_or(|(at, _)| now.saturating_sub(at) >= 60);
    let (at, unreported) = if notify {
        (now, 0)
    } else {
        (previous.expect("previous notice exists").0, accumulated)
    };
    tx.execute("INSERT INTO mailbox_notices VALUES (?1,?2,?3)
        ON CONFLICT(recipient) DO UPDATE SET last_at=excluded.last_at, unreported=excluded.unreported",
        params![recipient.as_str(), at, unreported])?;
    if notify {
        let actor = service_label();
        audit::append(
            tx,
            now,
            actor.clone(),
            AuditKind::InboxLimit,
            actor,
            AuditData::MailboxLimit {
                recipient: recipient.clone(),
                count: accumulated,
            },
        )?;
    }
    Ok(())
}

impl Store {
    pub fn threads(&self, recipient: Option<&LaneId>) -> Result<Vec<ThreadState>> {
        let mut statement = self.connection.prepare(
            "SELECT id, low, high, paused_at FROM mailbox_threads
             WHERE ?1 IS NULL OR (paused_at IS NOT NULL AND (low=?1 OR high=?1))
             ORDER BY paused_at IS NULL, activity_at DESC, id LIMIT 128",
        )?;
        let mut threads = statement.query([recipient.map(LaneId::as_str)])?;
        let mut output = Vec::new();
        while let Some(row) = threads.next()? {
            let id: String = row.get(0)?;
            let low: String = row.get(1)?;
            let high: String = row.get(2)?;
            output.push(ThreadState {
                id: id.parse().map_err(|_| StoreError::InvalidRecord)?,
                first: LaneId::new(low).map_err(|_| StoreError::InvalidRecord)?,
                second: LaneId::new(high).map_err(|_| StoreError::InvalidRecord)?,
                paused_at: row.get(3)?,
            });
        }
        Ok(output)
    }

    pub fn thread_recipients(&self, id: MessageId) -> Result<Option<[LaneId; 2]>> {
        Ok(thread_by_id(&self.connection, id)?.map(|row| [row.first, row.second]))
    }

    pub fn resume_thread(&mut self, id: MessageId, now: u64) -> Result<bool> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = id.to_string();
        let changed = tx.execute(
            "UPDATE mailbox_threads SET paused_at=NULL,activity_at=max(activity_at,?2)
            WHERE id=?1 AND paused_at IS NOT NULL",
            params![key, now],
        )?;
        if changed == 0 {
            return Ok(false);
        }
        tx.execute("DELETE FROM mailbox_activity WHERE thread=?1", [&key])?;
        tx.execute(
            "UPDATE messages SET deferred=0 WHERE pair_id=?1 AND deferred=1",
            [&key],
        )?;
        audit::append(
            &tx,
            now,
            service_label(),
            AuditKind::ThreadResumed,
            subject(id)?,
            AuditData::None,
        )?;
        tx.commit()?;
        Ok(true)
    }
}

pub(super) fn thread_by_id(db: &Connection, id: MessageId) -> Result<Option<ThreadState>> {
    db.query_row(
        "SELECT low, high, paused_at FROM mailbox_threads WHERE id=?1",
        [id.to_string()],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get(2)?,
            ))
        },
    )
    .optional()?
    .map(|(low, high, paused_at)| {
        Ok(ThreadState {
            id,
            first: LaneId::new(low).map_err(|_| StoreError::InvalidRecord)?,
            second: LaneId::new(high).map_err(|_| StoreError::InvalidRecord)?,
            paused_at,
        })
    })
    .transpose()
}

fn subject(id: MessageId) -> Result<Label> {
    Label::new(id.to_string()).map_err(|_| StoreError::InvalidRecord)
}

pub(super) fn service_label() -> Label {
    Label::new("fleet").expect("valid service label")
}
