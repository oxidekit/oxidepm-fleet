use std::collections::BTreeMap;
use std::num::NonZeroU64;

use fleet_types::{AuditData, AuditKind, Label, Lane};
use rusqlite::{params, Connection, TransactionBehavior};
use serde::Serialize;

use crate::{audit, Result, Store, StoreError};

#[derive(Clone, Copy, Debug)]
pub struct ObservationTiming {
    pub stale_after: u64,
    pub down_after: NonZeroU64,
}

impl ObservationTiming {
    pub fn for_poll(poll: NonZeroU64) -> Self {
        Self {
            stale_after: poll.get().saturating_mul(3).max(30),
            down_after: NonZeroU64::new(20).expect("positive timeout"),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Observation {
    pub lane: Lane,
    pub observed_at: u64,
    pub age_secs: u64,
    pub stale: bool,
}

struct State {
    now: u64,
    failed_since: Option<u64>,
    down: bool,
}

impl Store {
    /// A good snapshot replaces the lane set. A stale source row retains its last observed value.
    pub fn record_observations(&mut self, lanes: &[Lane], now: u64) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let state = state(&tx)?;
        let now = now.max(state.now);
        let old = read_rows(&tx)?;
        let mut names = std::collections::BTreeSet::new();
        tx.execute("DELETE FROM observations", [])?;
        for lane in lanes {
            if !names.insert(&lane.name) || lane.name.is_empty() {
                return Err(StoreError::InvalidRecord);
            }
            let stale = lane.stale_since.is_some();
            let mut value = lane.clone();
            let mut at = now;
            if let Some((previous, observed_at, _)) = old.get(&lane.name).filter(|_| stale) {
                value = previous.clone();
                value.stale_since.clone_from(&lane.stale_since);
                at = *observed_at;
            }
            let payload = serde_json::to_vec(&value).map_err(|_| StoreError::InvalidRecord)?;
            tx.execute(
                "INSERT INTO observations VALUES (?1, ?2, ?3, ?4)",
                params![lane.name, payload, at, stale],
            )?;
        }
        tx.execute(
            "UPDATE observation_state SET now = ?1, failed_since = NULL, down = 0",
            [now],
        )?;
        if state.down {
            audit_transition(
                &tx,
                now,
                AuditKind::ObservationRecovered,
                lanes.len() as u64,
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn record_observation_failure(
        &mut self,
        now: u64,
        timing: ObservationTiming,
    ) -> Result<()> {
        self.update_outage(now, timing, true)
    }

    pub fn tick_observations(&mut self, now: u64, timing: ObservationTiming) -> Result<()> {
        self.update_outage(now, timing, false)
    }

    fn update_outage(&mut self, now: u64, timing: ObservationTiming, failed: bool) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let state = state(&tx)?;
        let now = now.max(state.now);
        let first = state.failed_since.or(failed.then_some(now));
        let down =
            state.down || first.is_some_and(|at| now.saturating_sub(at) >= timing.down_after.get());
        if down && !state.down {
            let count = tx.query_row("SELECT count(*) FROM observations", [], |row| row.get(0))?;
            audit_transition(&tx, now, AuditKind::ObservationStale, count)?;
        }
        if first != state.failed_since || down != state.down || first.is_some() && now != state.now
        {
            tx.execute(
                "UPDATE observation_state SET now = ?1, failed_since = ?2, down = ?3",
                params![now, first, down],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn observations(&self, now: u64, timing: ObservationTiming) -> Result<Vec<Observation>> {
        let tx = self.connection.unchecked_transaction()?;
        let state = state(&tx)?;
        let now = now.max(state.now);
        let down = state.down
            || state
                .failed_since
                .is_some_and(|at| now.saturating_sub(at) >= timing.down_after.get());
        let rows = read_rows(&tx)?;
        tx.commit()?;
        Ok(rows
            .into_values()
            .map(|(lane, observed_at, source_stale)| {
                let age_secs = now.saturating_sub(observed_at);
                Observation {
                    lane,
                    observed_at,
                    age_secs,
                    stale: source_stale || down || age_secs >= timing.stale_after.max(30),
                }
            })
            .collect())
    }
}

fn state(connection: &Connection) -> Result<State> {
    Ok(connection.query_row(
        "SELECT now, failed_since, down FROM observation_state",
        [],
        |row| {
            Ok(State {
                now: row.get(0)?,
                failed_since: row.get(1)?,
                down: row.get(2)?,
            })
        },
    )?)
}

type Rows = BTreeMap<String, (Lane, u64, bool)>;

fn read_rows(connection: &Connection) -> Result<Rows> {
    let mut statement =
        connection.prepare("SELECT name, payload, observed_at, source_stale FROM observations")?;
    let mut rows = statement.query([])?;
    let mut output = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let payload: Vec<u8> = row.get(1)?;
        let lane = serde_json::from_slice(&payload).map_err(|_| StoreError::InvalidRecord)?;
        output.insert(row.get(0)?, (lane, row.get(2)?, row.get(3)?));
    }
    Ok(output)
}

fn audit_transition(
    tx: &rusqlite::Transaction<'_>,
    now: u64,
    kind: AuditKind,
    count: u64,
) -> Result<()> {
    let actor = Label::new("fleet").expect("valid label");
    audit::append(
        tx,
        now,
        actor.clone(),
        kind,
        actor,
        AuditData::Count { count },
    )?;
    Ok(())
}
