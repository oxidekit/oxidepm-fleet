use serde::{Deserialize, Serialize};

use crate::{Activity, IdentityResult, Label, LaneState, MaskedLabel, Reading};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRecord {
    pub host: Label,
    pub lane: Label,
    pub participant: Label,
    pub state: Activity,
    pub state_since: u64,
    pub beat_at: Option<u64>,
    pub fresh_until: Option<u64>,
    pub workflow: Option<Label>,
    pub workflow_started_at: Option<u64>,
    pub model: Option<Label>,
    pub account_label: MaskedLabel,
    pub identity: IdentityResult,
    pub identity_checked_at: Option<u64>,
    pub meter_5h: Option<SessionMeter>,
    pub meter_7d: Option<SessionMeter>,
    pub process: Option<SessionProcess>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionMeter {
    pub used_pct: Option<Reading<100>>,
    pub observed_at: u64,
    pub expires_at: u64,
    pub stale: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionProcess {
    pub state: LaneState,
    pub last_output_at: Option<u64>,
    pub observed_at: u64,
    pub expires_at: u64,
    pub stale: bool,
    pub stuck: bool,
}

#[derive(Debug, Serialize)]
pub struct SessionRow<'a> {
    pub host: &'a Label,
    pub lane: &'a Label,
    pub participant: &'a Label,
    pub state: Activity,
    pub state_age: u64,
    pub heartbeat_age: Option<u64>,
    pub stale: bool,
    pub workflow: Option<&'a Label>,
    pub workflow_age: Option<u64>,
    pub model: Option<&'a Label>,
    pub account_label: &'a MaskedLabel,
    pub identity: IdentityResult,
    pub identity_checked_at: Option<u64>,
    pub meters: Meters,
    pub process: Option<ProcessRow>,
    pub flags: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct Meters {
    #[serde(rename = "5h")]
    pub hours_5: MeterRow,
    #[serde(rename = "7d")]
    pub days_7: MeterRow,
}

#[derive(Debug, Serialize)]
pub struct MeterRow {
    pub status: &'static str,
    pub age_secs: Option<u64>,
    pub used_pct: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct ProcessRow {
    pub state: LaneState,
    pub last_output_age: Option<u64>,
    pub age_secs: u64,
    pub stale: bool,
    pub stuck: bool,
}

impl SessionRecord {
    pub fn view(&self, now: u64, silence_after: u64) -> SessionRow<'_> {
        let age = |at: u64| now.saturating_sub(at);
        let stale = self.fresh_until.is_none_or(|expiry| now >= expiry);
        let state = if stale { Activity::Unknown } else { self.state };
        let state_since = if stale {
            self.fresh_until.unwrap_or(self.state_since)
        } else {
            self.state_since
        };
        let process = self.process.as_ref().map(|process| ProcessRow {
            state: process.state,
            last_output_age: process.last_output_at.map(age),
            age_secs: age(process.observed_at),
            stale: process.stale || now >= process.expires_at,
            stuck: process.stuck,
        });
        let mut flags = Vec::new();
        if self.identity == IdentityResult::Mismatch {
            flags.push("identity_mismatch");
        }
        if state == Activity::Busy
            && process.as_ref().is_some_and(|process| {
                !process.stale
                    && process
                        .last_output_age
                        .is_some_and(|age| age >= silence_after)
            })
        {
            flags.push("busy_but_silent");
        }
        SessionRow {
            host: &self.host,
            lane: &self.lane,
            participant: &self.participant,
            state,
            state_age: age(state_since),
            heartbeat_age: self.beat_at.map(age),
            stale,
            workflow: self.workflow.as_ref().filter(|_| !stale),
            workflow_age: self.workflow_started_at.filter(|_| !stale).map(age),
            model: self.model.as_ref().filter(|_| !stale),
            account_label: &self.account_label,
            identity: self.identity,
            identity_checked_at: self.identity_checked_at,
            meters: Meters {
                hours_5: meter(self.meter_5h.as_ref(), now),
                days_7: meter(self.meter_7d.as_ref(), now),
            },
            process,
            flags,
        }
    }
}

fn meter(meter: Option<&SessionMeter>, now: u64) -> MeterRow {
    let Some(meter) = meter else {
        return MeterRow {
            status: "unknown",
            age_secs: None,
            used_pct: None,
        };
    };
    let status = if meter.stale || now >= meter.expires_at {
        "stale"
    } else if meter.used_pct.is_some() {
        "fresh"
    } else {
        "unknown"
    };
    MeterRow {
        status,
        age_secs: Some(now.saturating_sub(meter.observed_at)),
        used_pct: meter.used_pct.map(f64::from),
    }
}
