use std::collections::BTreeSet;

use fleet_types::{AuditData, AuditEntry, AuditHash, AuditKind, Label, Version};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Result, Store, StoreError};

const ROW_LIMIT: usize = 256;
const ZERO: AuditHash = AuditHash::new([0; 32]);

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    schema: Version,
    seq: u64,
    at: u64,
    actor: Label,
    kind: AuditKind,
    subject: Label,
    data: AuditData,
}

struct Anchor {
    seq: u64,
    hash: AuditHash,
}

impl Store {
    pub fn append_audit(
        &mut self,
        at: u64,
        actor: Label,
        kind: AuditKind,
        subject: Label,
        data: AuditData,
    ) -> Result<AuditEntry> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let entry = append(&tx, at, actor, kind, subject, data)?;
        tx.commit()?;
        Ok(entry)
    }

    pub fn verify_chain(&mut self) -> Result<u64> {
        let tx = self.connection.transaction()?;
        let seq = verify(&tx)?;
        tx.commit()?;
        Ok(seq)
    }

    pub fn audit_entries(&self, limit: usize) -> Result<Vec<AuditEntry>> {
        let mut statement = self
            .connection
            .prepare("SELECT seq, at, payload, prev_hash, hash FROM audit ORDER BY seq LIMIT ?1")?;
        let mut rows = statement.query([limit.min(ROW_LIMIT)])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            entries.push(decode(row)?);
        }
        Ok(entries)
    }

    pub fn recent_route_decisions(&self, limit: usize) -> Result<Vec<AuditEntry>> {
        let mut statement = self.connection.prepare(
            "SELECT seq, at, payload, prev_hash, hash FROM audit
             WHERE json_extract(CAST(payload AS TEXT), '$.kind') = 'router.decision'
             ORDER BY seq DESC LIMIT ?1",
        )?;
        let mut rows = statement.query([limit.min(ROW_LIMIT)])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            entries.push(decode(row)?);
        }
        Ok(entries)
    }

    pub fn report_events(&self, since: u64, now: u64) -> Result<(Vec<AuditEntry>, bool)> {
        let mut statement = self.connection.prepare(
            "SELECT seq, at, payload, prev_hash, hash FROM audit
             WHERE at BETWEEN ?1 AND ?2
               AND json_extract(CAST(payload AS TEXT), '$.kind') IN ('gate.verdict', 'router.decision')
             ORDER BY at DESC, seq DESC LIMIT ?3",
        )?;
        let mut rows = statement.query(params![since, now, ROW_LIMIT + 1])?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next()? {
            if entries.len() == ROW_LIMIT {
                return Ok((entries, true));
            }
            entries.push(decode(row)?);
        }
        Ok((entries, false))
    }

    /// Remove the expired prefix after verifying the chain. Retention is enabled by store settings.
    pub fn compact(&mut self, now: u64) -> Result<usize> {
        let Some(days) = self.settings.audit_keep_days else {
            return Ok(0);
        };
        let cutoff = now.saturating_sub(u64::from(days.get()) * 86_400);
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let tail = verify(&tx)?;
        let keep = tx
            .query_row(
                "SELECT seq FROM audit WHERE at >= ?1 ORDER BY seq LIMIT 1",
                [cutoff],
                |row| row.get::<_, u64>(0),
            )
            .optional()?;
        let through = keep.map_or(tail, |seq| seq - 1);
        let anchor = read_anchor(&tx, false)?;
        if through <= anchor.seq {
            return Ok(0);
        }
        let hash = tx.query_row("SELECT hash FROM audit WHERE seq = ?1", [through], |row| {
            row.get::<_, Vec<u8>>(0)
        })?;
        tx.execute(
            "UPDATE audit_state SET compacting = 1 WHERE singleton = 1",
            [],
        )?;
        let removed = tx.execute("DELETE FROM audit WHERE seq <= ?1", [through])?;
        tx.execute(
            "UPDATE audit_state SET anchor_seq = ?1, anchor_hash = ?2, compacting = 0 WHERE singleton = 1",
            params![through, hash],
        )?;
        tx.commit()?;
        Ok(removed)
    }
}

#[derive(Serialize)]
pub struct LaneEvent {
    pub seq: u64,
    pub at: u64,
    pub lane: Label,
    pub kind: AuditKind,
}

pub(super) fn lane_events(
    db: &Connection,
    lanes: &BTreeSet<&str>,
    start: u64,
    now: u64,
) -> Result<Vec<LaneEvent>> {
    let lanes = serde_json::to_string(lanes).map_err(|_| StoreError::InvalidRecord)?;
    let mut statement = db.prepare(
        "WITH relevant AS (
            SELECT seq, at, payload, prev_hash, hash,
                   json_extract(CAST(payload AS TEXT), '$.kind') AS kind,
                   json_extract(CAST(payload AS TEXT), '$.subject') AS subject,
                   json_extract(CAST(payload AS TEXT), '$.data.lane') AS session_lane
            FROM audit WHERE at BETWEEN ?1 AND ?2
         )
         SELECT seq, at, payload, prev_hash, hash FROM relevant
         WHERE (kind IN ('recorded','gate.assessed','gate.verdict')
                AND subject IN (SELECT value FROM json_each(?3)))
            OR (kind IN ('session.seen','session.lost','session.identity_changed','session.identity_mismatch')
                AND session_lane IN (SELECT value FROM json_each(?3)))
         ORDER BY at DESC, seq DESC LIMIT ?4",
    )?;
    let mut rows = statement.query(params![start, now, lanes, ROW_LIMIT])?;
    let mut events = Vec::new();
    while let Some(row) = rows.next()? {
        let entry = decode(row)?;
        let lane = match entry.data {
            AuditData::Session { lane, .. } => lane,
            _ => entry.subject,
        };
        events.push(LaneEvent {
            seq: entry.seq,
            at: entry.at,
            lane,
            kind: entry.kind,
        });
    }
    Ok(events)
}

pub(crate) fn append(
    tx: &Transaction<'_>,
    at: u64,
    actor: Label,
    kind: AuditKind,
    subject: Label,
    data: AuditData,
) -> Result<AuditEntry> {
    let prev = read_anchor(tx, true)?;
    let seq = prev.seq.checked_add(1).ok_or(StoreError::InvalidRecord)?;
    let payload = Payload {
        schema: Version,
        seq,
        at,
        actor,
        kind,
        subject,
        data,
    };
    let bytes = serde_json::to_vec(&payload).map_err(|_| StoreError::InvalidRecord)?;
    let hash = hash_record(prev.hash, &bytes);
    tx.execute(
        "INSERT INTO audit (seq, at, payload, prev_hash, hash) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![seq, at, bytes, prev.hash.as_bytes(), hash.as_bytes()],
    )?;
    Ok(entry(payload, prev.hash, hash))
}

fn decode(row: &Row<'_>) -> Result<AuditEntry> {
    let seq = row.get::<_, u64>(0)?;
    let at = row.get::<_, u64>(1)?;
    let bytes = row
        .get_ref(2)?
        .as_blob()
        .map_err(|_| StoreError::BadAudit { seq })?;
    if bytes.len() > 4096 {
        return Err(StoreError::BadAudit { seq });
    }
    let prev_hash = AuditHash::new(
        row.get::<_, [u8; 32]>(3)
            .map_err(|_| StoreError::BadAudit { seq })?,
    );
    let hash = AuditHash::new(
        row.get::<_, [u8; 32]>(4)
            .map_err(|_| StoreError::BadAudit { seq })?,
    );
    let payload: Payload =
        serde_json::from_slice(bytes).map_err(|_| StoreError::BadAudit { seq })?;
    if payload.seq != seq || payload.at != at || hash_record(prev_hash, bytes) != hash {
        return Err(StoreError::BadAudit { seq });
    }
    Ok(entry(payload, prev_hash, hash))
}

fn entry(payload: Payload, prev_hash: AuditHash, hash: AuditHash) -> AuditEntry {
    AuditEntry {
        schema: payload.schema,
        seq: payload.seq,
        at: payload.at,
        actor: payload.actor,
        kind: payload.kind,
        subject: payload.subject,
        data: payload.data,
        prev_hash,
        hash,
    }
}

fn read_anchor(db: &Connection, tail: bool) -> Result<Anchor> {
    let sql = if tail {
        "SELECT tail_seq, tail_hash FROM audit_state WHERE singleton = 1 AND compacting = 0"
    } else {
        "SELECT anchor_seq, anchor_hash FROM audit_state WHERE singleton = 1 AND compacting = 0"
    };
    let (seq, hash) = db.query_row(sql, [], |row| {
        Ok((row.get::<_, u64>(0)?, row.get::<_, [u8; 32]>(1)?))
    })?;
    let hash = AuditHash::new(hash);
    if seq == 0 && hash != ZERO {
        return Err(StoreError::BadAudit { seq });
    }
    Ok(Anchor { seq, hash })
}

fn verify(db: &Connection) -> Result<u64> {
    let mut prior = read_anchor(db, false)?;
    let tail = read_anchor(db, true)?;
    let mut statement =
        db.prepare("SELECT seq, at, payload, prev_hash, hash FROM audit ORDER BY seq")?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let entry = decode(row)?;
        if prior.seq.checked_add(1) != Some(entry.seq) || prior.hash != entry.prev_hash {
            return Err(StoreError::BadAudit { seq: entry.seq });
        }
        prior = Anchor {
            seq: entry.seq,
            hash: entry.hash,
        };
    }
    if (prior.seq, prior.hash) != (tail.seq, tail.hash) {
        return Err(StoreError::BadAudit {
            seq: prior.seq.saturating_add(1),
        });
    }
    Ok(tail.seq)
}

fn hash_record(previous: AuditHash, bytes: &[u8]) -> AuditHash {
    let mut hasher = Sha256::new();
    hasher.update(previous.as_bytes());
    hasher.update(bytes);
    AuditHash::new(hasher.finalize().into())
}
