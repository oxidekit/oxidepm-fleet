use std::collections::BTreeMap;

use fleet_types::{
    AuditData, AuditKind, HoldFeed, HoldOrigin, HoldPanel, HoldRecord, HoldRow, Label,
    StickyRecord, Text,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use crate::{audit, Result, Store, StoreError};

const HOLD_MAX_AGE: u64 = 90;
pub struct RoutingInputs {
    pub holds: HoldPanel,
    pub sticky: Option<StickyRecord>,
    generation: u64,
}

impl Store {
    pub fn hold_source_time(&self, feed: HoldFeed) -> Result<Option<u64>> {
        observed_at(&self.connection, feed)
    }

    pub fn sync_holds(&mut self, feed: HoldFeed, rows: Vec<HoldRecord>, now: u64) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if observed_at(&tx, feed)?.is_some_and(|at| now < at) {
            return Ok(());
        }
        let mut previous = read_holds(&tx, feed)?;
        let mut changed = false;
        let mut seen = std::collections::BTreeSet::new();
        for mut hold in rows {
            if !seen.insert(hold.target.as_str().to_owned()) {
                return Err(StoreError::InvalidRecord);
            }
            let old = previous.remove(hold.target.as_str());
            if old
                .as_ref()
                .and_then(|row| row.set_at)
                .is_some_and(|at| at > now)
            {
                continue;
            }
            if old
                .as_ref()
                .is_some_and(|old| old.reason == hold.reason && old.until == hold.until)
            {
                let old = old.as_ref().expect("checked previous hold");
                if old.source == HoldOrigin::Operator {
                    hold.source = old.source;
                }
                hold.set_at = old.set_at;
            }
            if old.as_ref() != Some(&hold) {
                if let Some(old) = old.as_ref() {
                    clear_sticky(&tx, old)?;
                }
                clear_sticky(&tx, &hold)?;
                put(&tx, feed, &hold)?;
                changed = true;
            }
        }
        for old in previous.into_values() {
            if old.set_at.is_some_and(|at| at > now) {
                continue;
            }
            clear_sticky(&tx, &old)?;
            tx.execute(
                "DELETE FROM holds WHERE source = ?1 AND target = ?2",
                params![feed.name(), old.target.as_str()],
            )?;
            changed = true;
        }
        tx.execute(
            "INSERT INTO hold_sources VALUES (?1, ?2)
             ON CONFLICT(source) DO UPDATE SET observed_at = excluded.observed_at",
            params![feed.name(), now],
        )?;
        if changed {
            bump(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn record_hold_action(
        &mut self,
        feed: HoldFeed,
        hold: HoldRecord,
        lift: bool,
        now: u64,
    ) -> Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous = read_holds(&tx, feed)?.remove(hold.target.as_str());
        if let Some(previous) = &previous {
            clear_sticky(&tx, previous)?;
        }
        clear_sticky(&tx, &hold)?;
        let (kind, reason) = if lift {
            if feed == HoldFeed::Core {
                tx.execute(
                    "DELETE FROM holds WHERE source = ?1 AND target = ?2",
                    params![feed.name(), hold.target.as_str()],
                )?;
            }
            (AuditKind::HoldLift, None)
        } else {
            if feed == HoldFeed::Core || previous.as_ref().is_none_or(|row| row.until <= hold.until)
            {
                put(&tx, feed, &hold)?;
            }
            let cut = hold.reason.as_str().floor_char_boundary(80);
            (
                AuditKind::HoldSet,
                Some(
                    Text::new(&hold.reason.as_str()[..cut])
                        .map_err(|_| StoreError::InvalidRecord)?,
                ),
            )
        };
        audit::append(
            &tx,
            now,
            constant("fleet"),
            kind,
            constant("hold"),
            AuditData::Hold {
                target: hold.target,
                until: hold.until,
                source: hold.source,
                reason,
            },
        )?;
        bump(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn holds(&self, now: u64) -> Result<HoldPanel> {
        let tx = self.connection.unchecked_transaction()?;
        let panel = panel(&tx, now)?;
        tx.commit()?;
        Ok(panel)
    }

    pub fn routing_inputs(&self, lane: &Label, project: &Label, now: u64) -> Result<RoutingInputs> {
        let tx = self.connection.unchecked_transaction()?;
        let generation = generation(&tx)?;
        let holds = panel(&tx, now)?;
        let raw = tx
            .query_row(
                "SELECT agent, account, chosen_at FROM sticky WHERE lane = ?1 AND project = ?2",
                params![lane.as_str(), project.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get(2)?,
                    ))
                },
            )
            .optional()?;
        let sticky = raw
            .map(|(agent, account, chosen_at)| {
                Ok::<_, StoreError>(StickyRecord {
                    lane: lane.clone(),
                    agent: Label::new(agent).map_err(|_| StoreError::InvalidRecord)?,
                    account: Label::new(account).map_err(|_| StoreError::InvalidRecord)?,
                    chosen_at,
                })
            })
            .transpose()?;
        tx.commit()?;
        Ok(RoutingInputs {
            holds,
            sticky,
            generation,
        })
    }

    pub fn commit_route(
        &mut self,
        inputs: &RoutingInputs,
        lane: &Label,
        project: Label,
        selected: Option<StickyRecord>,
        data: AuditData,
        now: u64,
    ) -> Result<bool> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if generation(&tx)? != inputs.generation {
            return Ok(false);
        }
        if let Some(sticky) = selected {
            tx.execute(
                "INSERT INTO sticky VALUES (?1,?2,?3,?4,?5)
                ON CONFLICT(lane) DO UPDATE SET project=excluded.project, agent=excluded.agent,
                account=excluded.account, chosen_at=excluded.chosen_at",
                params![
                    sticky.lane.as_str(),
                    project.as_str(),
                    sticky.agent.as_str(),
                    sticky.account.as_str(),
                    sticky.chosen_at
                ],
            )?;
        } else {
            tx.execute(
                "DELETE FROM sticky WHERE lane=?1 AND project=?2",
                params![lane.as_str(), project.as_str()],
            )?;
        }
        audit::append(
            &tx,
            now,
            constant("fleet"),
            AuditKind::RouterDecision,
            project,
            data,
        )?;
        tx.commit()?;
        Ok(true)
    }
}

fn constant(label: &str) -> Label {
    Label::new(label).expect("valid static label")
}

fn generation(db: &Connection) -> Result<u64> {
    Ok(db.query_row("SELECT generation FROM hold_state", [], |row| row.get(0))?)
}

fn bump(db: &Connection) -> Result<()> {
    db.execute("UPDATE hold_state SET generation = generation + 1", [])?;
    Ok(())
}

fn observed_at(db: &Connection, feed: HoldFeed) -> Result<Option<u64>> {
    Ok(db
        .query_row(
            "SELECT observed_at FROM hold_sources WHERE source = ?1",
            [feed.name()],
            |row| row.get(0),
        )
        .optional()?)
}

fn read_holds(db: &Connection, feed: HoldFeed) -> Result<BTreeMap<String, HoldRecord>> {
    let mut statement = db.prepare("SELECT target, payload FROM holds WHERE source = ?1")?;
    let mut rows = statement.query([feed.name()])?;
    let mut values = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let payload: Vec<u8> = row.get(1)?;
        values.insert(
            row.get(0)?,
            serde_json::from_slice(&payload).map_err(|_| StoreError::InvalidRecord)?,
        );
    }
    Ok(values)
}

fn put(db: &Connection, feed: HoldFeed, row: &HoldRecord) -> Result<()> {
    let payload = serde_json::to_vec(row).map_err(|_| StoreError::InvalidRecord)?;
    db.execute(
        "INSERT INTO holds VALUES (?1, ?2, ?3)
         ON CONFLICT(source, target) DO UPDATE SET payload = excluded.payload",
        params![feed.name(), row.target.as_str(), payload],
    )?;
    Ok(())
}

fn clear_sticky(db: &Connection, row: &HoldRecord) -> Result<()> {
    db.execute(
        "DELETE FROM sticky WHERE lane = ?1 OR project = ?2 OR account = ?3",
        params![
            row.target.as_str(),
            row.project.as_ref().map(Label::as_str),
            row.account.as_ref().map(Label::as_str)
        ],
    )?;
    Ok(())
}

fn panel(db: &Connection, now: u64) -> Result<HoldPanel> {
    let mut rows = Vec::new();
    let mut stale_sources = Vec::new();
    for feed in [HoldFeed::Core, HoldFeed::Guard] {
        let observed = observed_at(db, feed)?;
        if observed.is_none_or(|at| now.saturating_sub(at) >= HOLD_MAX_AGE) {
            stale_sources.push(feed);
        }
        for hold in read_holds(db, feed)?
            .into_values()
            .filter(|hold| hold.until.is_none_or(|until| until > now))
        {
            let age_secs = now.saturating_sub(hold.set_at.or(observed).unwrap_or(now));
            let waiting = format!("waiting: {}", hold.reason.as_str().replace('\n', " "));
            rows.push(HoldRow {
                hold,
                waiting,
                age_secs,
            });
        }
    }
    Ok(HoldPanel {
        rows,
        stale_sources,
    })
}
