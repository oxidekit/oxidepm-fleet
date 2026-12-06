use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use fleet_store::private::PrivateDir;
use fleet_types::{Bounded, Label, MeterWindow, Reading, Version};
use serde::{Deserialize, Serialize};

use super::{read_json, PresenceError, Rejection, MAX_FUTURE_SECS, STATE_LIMIT};

const METER_FILE: &str = "meters.json";
const METER_LIMIT: usize = 256;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    account: Label,
    window: MeterWindow,
    used_pct: Option<Reading<100>>,
    observed_at: u64,
    expires_at: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    schema: Version,
    meters: Bounded<Input, METER_LIMIT>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MeterState {
    Unavailable,
    Fresh,
    Stale,
}

#[derive(Clone, Debug, Serialize)]
pub struct MeterReading {
    pub state: MeterState,
    pub age_secs: Option<u64>,
    pub used_pct: Option<f64>,
    pub observed_at: Option<u64>,
    pub expires_at: Option<u64>,
}

type MeterKey = (Label, MeterWindow);

pub struct MeterReader {
    directory: PrivateDir,
    accepted: BTreeMap<MeterKey, Input>,
    refreshed: BTreeSet<MeterKey>,
    observed_through: u64,
    rejection: Option<Rejection>,
}

impl MeterReader {
    pub fn open(root: &Path) -> Result<Self, PresenceError> {
        Ok(Self {
            directory: PrivateDir::open(root)?,
            accepted: BTreeMap::new(),
            refreshed: BTreeSet::new(),
            observed_through: 0,
            rejection: None,
        })
    }

    pub fn refresh(&mut self, now: u64) {
        self.observed_through = self.observed_through.max(now);
        self.refreshed.clear();
        let meters = match self.load(now) {
            Ok(meters) => meters,
            Err(rejection) => {
                self.rejection = Some(rejection);
                return;
            }
        };
        self.rejection = None;
        for (key, meter) in meters {
            if self.accepted.get(&key).is_some_and(|old| {
                old.observed_at > meter.observed_at
                    || (old.observed_at == meter.observed_at
                        && (old.used_pct != meter.used_pct || old.expires_at != meter.expires_at))
            }) {
                self.rejection = Some(Rejection::Replay);
                continue;
            }
            if self.accepted.len() == METER_LIMIT && !self.accepted.contains_key(&key) {
                self.rejection = Some(Rejection::Oversized);
                continue;
            }
            self.refreshed.insert(key.clone());
            self.accepted.insert(key, meter);
        }
    }

    pub fn rejection(&self) -> Option<Rejection> {
        self.rejection
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &MeterKey> {
        self.accepted.keys()
    }

    pub fn reading(&self, account: &Label, window: MeterWindow, now: u64) -> MeterReading {
        let key = (account.clone(), window);
        let Some(meter) = self.accepted.get(&key) else {
            return MeterReading {
                state: MeterState::Unavailable,
                age_secs: None,
                used_pct: None,
                observed_at: None,
                expires_at: None,
            };
        };
        let now = now.max(self.observed_through);
        let state = if self.refreshed.contains(&key) && now < meter.expires_at {
            MeterState::Fresh
        } else {
            MeterState::Stale
        };
        MeterReading {
            state,
            age_secs: Some(now.saturating_sub(meter.observed_at)),
            used_pct: meter.used_pct.map(f64::from),
            observed_at: Some(meter.observed_at),
            expires_at: Some(meter.expires_at),
        }
    }

    fn load(&self, now: u64) -> Result<BTreeMap<MeterKey, Input>, Rejection> {
        let Document {
            schema: Version,
            meters,
        } = read_json(&self.directory, METER_FILE, STATE_LIMIT)?;
        let mut validated = BTreeMap::new();
        for meter in meters.iter() {
            if meter.expires_at <= meter.observed_at {
                return Err(Rejection::Malformed);
            }
            if meter.observed_at > now.saturating_add(MAX_FUTURE_SECS) {
                return Err(Rejection::Future);
            }
            if validated
                .insert((meter.account.clone(), meter.window), meter.clone())
                .is_some()
            {
                return Err(Rejection::Malformed);
            }
        }
        Ok(validated)
    }
}
