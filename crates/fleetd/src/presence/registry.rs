use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use fleet_store::{ObservationTiming, Store};
use fleet_types::{
    IdentityResult, MaskedLabel, MeterWindow, SessionMeter, SessionProcess, SessionRecord,
};

use super::{IdentityBook, MeterReader, MeterState, Presence, PresenceError, Registry};

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Presence(#[from] PresenceError),
    #[error(transparent)]
    Store(#[from] fleet_store::StoreError),
}

pub struct SessionRegistry {
    root: PathBuf,
    meters: MeterReader,
    timing: ObservationTiming,
}

impl SessionRegistry {
    pub fn open(root: &Path) -> Result<Self, SessionError> {
        Ok(Self {
            root: root.into(),
            meters: MeterReader::open(root)?,
            timing: ObservationTiming::for_poll(NonZeroU64::new(30).expect("positive interval")),
        })
    }

    pub fn refresh(&mut self, store: &mut Store, now: u64) -> Result<(), SessionError> {
        let presence = Presence::open(&self.root, Registry::load(&self.root)?)?.observe(now)?;
        let now = presence.observed_through;
        let observations = store.observations(now, self.timing)?;
        let by_lane: BTreeMap<_, _> = observations
            .iter()
            .map(|record| (record.lane.name.as_str(), record))
            .collect();
        self.meters.refresh(now);
        let mut sessions = Vec::with_capacity(presence.rows.len());
        for participant in presence.rows {
            let report = match &participant.account {
                Some(account) => IdentityBook::report(&self.root, account)?
                    .filter(|report| report.checked_at <= now),
                None => None,
            };
            let reading = |window| {
                let meter = self
                    .meters
                    .reading(participant.account.as_ref()?, window, now);
                Some(SessionMeter {
                    used_pct: meter.used_pct.and_then(|pct| pct.try_into().ok()),
                    observed_at: meter.observed_at?,
                    expires_at: meter.expires_at?,
                    stale: meter.state == MeterState::Stale,
                })
            };
            let process = by_lane
                .get(participant.id.lane.as_str())
                .map(|record| SessionProcess {
                    state: record.lane.state,
                    last_output_at: record
                        .lane
                        .last_output_secs
                        .map(|age| record.observed_at.saturating_sub(age)),
                    observed_at: record.observed_at,
                    expires_at: record.observed_at.saturating_add(self.timing.stale_after),
                    stale: record.stale,
                    stuck: record.lane.stuck,
                });
            sessions.push(SessionRecord {
                host: participant.id.host,
                lane: participant.id.lane,
                participant: participant.id.participant,
                state: participant.state,
                state_since: participant
                    .beat_at
                    .filter(|_| !participant.stale)
                    .unwrap_or(now),
                beat_at: participant.beat_at,
                fresh_until: participant.fresh_until,
                workflow: participant.workflow,
                workflow_started_at: participant.workflow_started_at,
                model: participant.model,
                identity: report
                    .as_ref()
                    .map_or(IdentityResult::Unknown, |report| report.result),
                identity_checked_at: report.as_ref().map(|report| report.checked_at),
                account_label: report
                    .map_or_else(MaskedLabel::unknown, |report| report.masked_label),
                meter_5h: reading(MeterWindow::Hours5),
                meter_7d: reading(MeterWindow::Days7),
                process,
            });
        }
        store.sync_sessions(sessions, now)?;
        Ok(())
    }
}
