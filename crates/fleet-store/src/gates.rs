use std::collections::BTreeSet;
use std::num::NonZeroU32;

use fleet_types::{
    AuditData, AuditKind, GateAssessment, GateKey, GateProof, GateRecord, Label, RequiredGate,
    Tier, Verdict,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;

use crate::{audit, Result, Store, StoreError};

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Sampling {
    pub low_seen: u64,
    pub sampled: u64,
    pub held: u64,
}

impl Sampling {
    pub fn interval(self, configured: NonZeroU32) -> u32 {
        if self.held.saturating_mul(20) > self.sampled {
            1
        } else {
            configured.get()
        }
    }
}

impl Store {
    pub fn assess_gate(&mut self, assessment: GateAssessment, now: u64) -> Result<GateRecord> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = &assessment.key;
        if let Some(existing) = gate(&tx, key)? {
            return if existing.assessment == assessment {
                Ok(existing)
            } else {
                Err(StoreError::GateConflict)
            };
        }
        let mut sample = sampling(&tx, &key.project)?;
        let interval = sample.interval(assessment.sample_every);
        let sampled = if assessment.tier == Tier::Low {
            sample.low_seen = sample
                .low_seen
                .checked_add(1)
                .ok_or(StoreError::InvalidRecord)?;
            write_sampling(&tx, &key.project, sample)?;
            sample.low_seen.is_multiple_of(u64::from(interval))
        } else {
            false
        };
        let row = GateRecord {
            assessment,
            sampled,
            sampling_interval: interval,
            round: 0,
            verdict: None,
            evidence: None,
            checks_passed: None,
            checkers: Vec::new(),
        };
        let key = &row.assessment.key;
        tx.execute(
            "INSERT INTO gates VALUES (?1,?2,?3,?4)",
            params![
                key.project.as_str(),
                key.lane.as_str(),
                key.revision.as_str(),
                payload(&row)?
            ],
        )?;
        log(&tx, &row, AuditKind::GateAssessed, now)?;
        tx.commit()?;
        Ok(row)
    }

    pub fn gate(&self, key: &GateKey) -> Result<Option<GateRecord>> {
        gate(&self.connection, key)
    }

    pub fn recent_gates(&self, limit: usize) -> Result<Vec<GateRecord>> {
        let mut statement = self
            .connection
            .prepare("SELECT payload FROM gates ORDER BY rowid DESC LIMIT ?1")?;
        let mut rows = statement.query([limit.min(256)])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            let payload: Vec<u8> = row.get(0)?;
            records.push(serde_json::from_slice(&payload).map_err(|_| StoreError::InvalidRecord)?);
        }
        Ok(records)
    }

    pub fn gate_sampling(&self, project: &Label) -> Result<Sampling> {
        sampling(&self.connection, project)
    }

    pub fn record_gate_verdict(
        &mut self,
        key: &GateKey,
        proof: GateProof,
        now: u64,
    ) -> Result<GateRecord> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut row = gate(&tx, key)?.ok_or(StoreError::GateUnavailable)?;
        if row.verdict == Some(Verdict::Merge) {
            return Err(StoreError::GateClosed);
        }
        validate_proof(&row.assessment, &proof)?;
        if tx.execute(
            "INSERT INTO gate_evidence VALUES (?1,?2,?3,?4) ON CONFLICT DO NOTHING",
            params![
                key.project.as_str(),
                key.lane.as_str(),
                key.revision.as_str(),
                proof.evidence.as_str()
            ],
        )? == 0
        {
            return Err(StoreError::GateEvidenceUsed);
        }
        if row.sampled && row.round == 0 {
            let mut sample = sampling(&tx, &key.project)?;
            sample.sampled = sample
                .sampled
                .checked_add(1)
                .ok_or(StoreError::InvalidRecord)?;
            if proof.verdict == Verdict::Hold {
                sample.held = sample
                    .held
                    .checked_add(1)
                    .ok_or(StoreError::InvalidRecord)?;
            }
            write_sampling(&tx, &key.project, sample)?;
        }
        row.round = row.round.checked_add(1).ok_or(StoreError::InvalidRecord)?;
        row.evidence = Some(proof.evidence);
        row.verdict = Some(proof.verdict);
        row.checks_passed = Some(proof.checks_passed);
        row.checkers = proof.checkers;
        tx.execute(
            "UPDATE gates SET payload=?4 WHERE project=?1 AND lane=?2 AND revision=?3",
            params![
                key.project.as_str(),
                key.lane.as_str(),
                key.revision.as_str(),
                payload(&row)?
            ],
        )?;
        log(&tx, &row, AuditKind::GateVerdict, now)?;
        tx.commit()?;
        Ok(row)
    }
}

fn validate_proof(assessment: &GateAssessment, proof: &GateProof) -> Result<()> {
    if proof.checkers.len() > 16
        || (proof.verdict == Verdict::Merge
            && assessment.required != RequiredGate::None
            && !proof.checks_passed)
    {
        return Err(StoreError::GateChecks);
    }
    let required = match assessment.required {
        RequiredGate::None | RequiredGate::Gates => 0,
        RequiredGate::OneReview => 1,
        RequiredGate::Extra => 2,
    };
    if required > 0 {
        let unique: BTreeSet<_> = proof.checkers.iter().collect();
        if unique.contains(&assessment.author)
            || unique.len() != proof.checkers.len()
            || unique.len() < required
        {
            return Err(StoreError::GateIndependence);
        }
    }
    Ok(())
}

fn payload(row: &GateRecord) -> Result<Vec<u8>> {
    serde_json::to_vec(row).map_err(|_| StoreError::InvalidRecord)
}

fn gate(db: &Connection, key: &GateKey) -> Result<Option<GateRecord>> {
    db.query_row(
        "SELECT payload FROM gates WHERE project=?1 AND lane=?2 AND revision=?3",
        params![
            key.project.as_str(),
            key.lane.as_str(),
            key.revision.as_str()
        ],
        |row| row.get::<_, Vec<u8>>(0),
    )
    .optional()?
    .map(|payload| serde_json::from_slice(&payload).map_err(|_| StoreError::InvalidRecord))
    .transpose()
}

fn sampling(db: &Connection, project: &Label) -> Result<Sampling> {
    Ok(db
        .query_row(
            "SELECT low_seen, sampled, held FROM gate_sampling WHERE project=?1",
            [project.as_str()],
            |row| {
                Ok(Sampling {
                    low_seen: row.get(0)?,
                    sampled: row.get(1)?,
                    held: row.get(2)?,
                })
            },
        )
        .optional()?
        .unwrap_or_default())
}

fn write_sampling(db: &Connection, project: &Label, sample: Sampling) -> Result<()> {
    db.execute("INSERT INTO gate_sampling VALUES (?1,?2,?3,?4)
        ON CONFLICT(project) DO UPDATE SET low_seen=excluded.low_seen,sampled=excluded.sampled,held=excluded.held",
        params![project.as_str(), sample.low_seen, sample.sampled, sample.held])?;
    Ok(())
}

fn log(tx: &Transaction<'_>, row: &GateRecord, kind: AuditKind, now: u64) -> Result<()> {
    let key = &row.assessment.key;
    audit::append(
        tx,
        now,
        Label::new("fleet").expect("valid label"),
        kind,
        key.lane.clone(),
        AuditData::Gate {
            project: key.project.clone(),
            revision: key.revision.clone(),
            tier: row.assessment.tier,
            required: row.assessment.required,
            sampled: row.sampled,
            interval: row.sampling_interval,
            round: row.round,
            evidence: row.evidence.clone(),
            verdict: row.verdict,
            checks_passed: row.checks_passed,
        },
    )?;
    Ok(())
}
