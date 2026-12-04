use std::collections::BTreeMap;

use fleet_types::{
    Activity, AuditData, AuditKind, IdentityResult, Label, MaskedLabel, SessionRecord,
};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};

use crate::{audit, Result, Store, StoreError};

type Key = (Label, Label, Label);

impl Store {
    pub fn sync_sessions(&mut self, sessions: Vec<SessionRecord>, now: u64) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (mut old, through) = read_sessions(&tx)?;
        let now = now.max(through);
        let mut seen = BTreeMap::new();
        for mut row in sessions {
            let key = (row.host.clone(), row.lane.clone(), row.participant.clone());
            if seen.insert(key.clone(), ()).is_some() {
                return Err(StoreError::InvalidRecord);
            }
            let previous = old.remove(&key);
            match &previous {
                None => {
                    session_event(&tx, now, AuditKind::SessionSeen, &row)?;
                    if row.identity == IdentityResult::Mismatch {
                        session_event(&tx, now, AuditKind::SessionIdentityMismatch, &row)?;
                    }
                }
                Some(previous) => {
                    if previous.state == row.state {
                        row.state_since = previous.state_since;
                    } else if row.state == Activity::Unknown {
                        row.state_since =
                            previous.fresh_until.filter(|at| *at <= now).unwrap_or(now);
                    }
                    if previous.identity != row.identity {
                        let kind = if row.identity == IdentityResult::Mismatch {
                            AuditKind::SessionIdentityMismatch
                        } else {
                            AuditKind::SessionIdentityChanged
                        };
                        session_event(&tx, now, kind, &row)?;
                    }
                }
            }
            if previous.as_ref() != Some(&row) {
                let payload = serde_json::to_vec(&row).map_err(|_| StoreError::InvalidRecord)?;
                tx.execute(
                    "INSERT INTO sessions VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(host, lane, participant) DO UPDATE SET payload = excluded.payload",
                    params![key.0.as_str(), key.1.as_str(), key.2.as_str(), payload],
                )?;
            }
        }
        for (key, row) in old {
            tx.execute(
                "DELETE FROM sessions WHERE host = ?1 AND lane = ?2 AND participant = ?3",
                params![key.0.as_str(), key.1.as_str(), key.2.as_str()],
            )?;
            session_event(&tx, now, AuditKind::SessionLost, &row)?;
        }
        if now > through {
            tx.execute("UPDATE session_state SET observed_through = ?1", [now])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn sessions(&self, now: u64) -> Result<(Vec<SessionRecord>, u64)> {
        let tx = self.connection.unchecked_transaction()?;
        let (rows, through) = read_sessions(&tx)?;
        tx.commit()?;
        Ok((rows.into_values().collect(), now.max(through)))
    }
}

pub(super) fn sender_identity(
    db: &Connection,
    participant: &Label,
    now: u64,
) -> Result<Option<(Label, MaskedLabel)>> {
    let mut statement = db.prepare("SELECT payload FROM sessions WHERE participant=?1")?;
    let mut rows = statement.query([participant.as_str()])?;
    let mut identity = None;
    while let Some(row) = rows.next()? {
        let payload: Vec<u8> = row.get(0)?;
        let session: SessionRecord =
            serde_json::from_slice(&payload).map_err(|_| StoreError::InvalidRecord)?;
        if session.beat_at.is_some_and(|at| at <= now)
            && session.fresh_until.is_some_and(|expiry| now < expiry)
        {
            let current = (session.host, session.account_label);
            if identity
                .as_ref()
                .is_some_and(|previous| previous != &current)
            {
                return Ok(None);
            }
            identity = Some(current);
        }
    }
    Ok(identity)
}

fn read_sessions(connection: &Connection) -> Result<(BTreeMap<Key, SessionRecord>, u64)> {
    let through =
        connection.query_row("SELECT observed_through FROM session_state", [], |row| {
            row.get(0)
        })?;
    let mut statement = connection.prepare("SELECT payload FROM sessions")?;
    let mut rows = statement.query([])?;
    let mut sessions = BTreeMap::new();
    while let Some(record) = rows.next()? {
        let payload: Vec<u8> = record.get(0)?;
        let row: SessionRecord =
            serde_json::from_slice(&payload).map_err(|_| StoreError::InvalidRecord)?;
        sessions.insert(
            (row.host.clone(), row.lane.clone(), row.participant.clone()),
            row,
        );
    }
    Ok((sessions, through))
}

fn session_event(
    tx: &Transaction<'_>,
    now: u64,
    kind: AuditKind,
    row: &SessionRecord,
) -> Result<()> {
    let actor = Label::new("fleet").expect("valid label");
    let data = AuditData::Session {
        host: row.host.clone(),
        lane: row.lane.clone(),
        participant: row.participant.clone(),
        identity: row.identity,
    };
    audit::append(tx, now, actor, kind, row.participant.clone(), data)?;
    Ok(())
}
