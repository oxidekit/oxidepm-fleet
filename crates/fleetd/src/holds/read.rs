use fleet_store::Observation;
use fleet_types::{HoldOrigin, HoldPanel, HoldRecord, Label, Text};
use serde::Deserialize;

use crate::router::{Block, HoldSource};

#[derive(Debug, thiserror::Error)]
pub enum HoldError {
    #[error("invalid hold data")]
    Invalid,
    #[error("unsupported process status schema {0}")]
    Schema(u32),
}

#[derive(Deserialize)]
struct CoreDocument {
    schema: u32,
    apps: Vec<CoreApp>,
}

#[derive(Deserialize)]
struct CoreApp {
    name: String,
    state: String,
    wait_reason: Option<String>,
    hold_reason: Option<String>,
    hold_until: Option<String>,
}

#[derive(Deserialize)]
struct GuardReply {
    exit_code: u32,
    result: GuardDocument,
}

#[derive(Deserialize)]
struct GuardDocument {
    active_holds: Vec<GuardRule>,
}

#[derive(Deserialize)]
struct GuardRule {
    tag: String,
    reason: String,
    expires_at: String,
}

pub fn core_holds(
    bytes: &[u8],
    observations: &[Observation],
    now: u64,
) -> Result<Vec<HoldRecord>, HoldError> {
    let document: CoreDocument = serde_json::from_slice(bytes).map_err(|_| HoldError::Invalid)?;
    if document.schema != 1 {
        return Err(HoldError::Schema(document.schema));
    }
    let mut rows = Vec::new();
    for app in document.apps {
        let parked = app.state == "waiting";
        let reason = app.hold_reason.or_else(|| {
            app.hold_until
                .as_ref()
                .filter(|_| parked)
                .and(app.wait_reason)
        });
        let Some(reason) = reason else { continue };
        let until = app.hold_until.as_deref().map(timestamp).transpose()?;
        if until.is_some_and(|at| at <= now) {
            continue;
        }
        let HoldTarget {
            target,
            project,
            account,
        } = target(&app.name, false, observations)?;
        let source = match reason.as_str() {
            "Sentinel login circuit breaker" | "Sentinel log rule matched" => HoldOrigin::Sentinel,
            _ => HoldOrigin::Unknown,
        };
        rows.push(HoldRecord {
            target,
            project,
            account,
            source,
            until,
            reason: clean_reason(&reason)?,
            set_at: None,
        });
    }
    Ok(rows)
}

pub fn guard_holds(bytes: &[u8], now: u64) -> Result<Vec<HoldRecord>, HoldError> {
    let reply: GuardReply = serde_json::from_slice(bytes).map_err(|_| HoldError::Invalid)?;
    if reply.exit_code != 0 {
        return Err(HoldError::Invalid);
    }
    let mut rows = std::collections::BTreeMap::<String, HoldRecord>::new();
    for rule in reply.result.active_holds {
        let until = timestamp(&rule.expires_at)?;
        if until <= now {
            continue;
        }
        let HoldTarget {
            target,
            project,
            account,
        } = target(&rule.tag, true, &[])?;
        let hold = HoldRecord {
            target,
            project,
            account,
            reason: clean_reason(&rule.reason)?,
            until: Some(until),
            source: HoldOrigin::Guard,
            set_at: None,
        };
        let old = rows
            .entry(hold.target.as_str().into())
            .or_insert_with(|| hold.clone());
        if hold.until > old.until {
            *old = hold;
        }
    }
    Ok(rows.into_values().collect())
}

pub fn timestamp(value: &str) -> Result<u64, HoldError> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .and_then(|time| u64::try_from(time.timestamp()).ok())
        .ok_or(HoldError::Invalid)
}

pub fn clean_reason(value: &str) -> Result<Text<256>, HoldError> {
    let text = Text::<4096>::from_terminal_input(value).map_err(|_| HoldError::Invalid)?;
    let line = text.as_str().replace('\n', " ");
    let line = line.trim();
    if line.is_empty() {
        return Err(HoldError::Invalid);
    }
    Text::new(&line[..line.floor_char_boundary(256)]).map_err(|_| HoldError::Invalid)
}

pub struct HoldTarget {
    pub target: Text<256>,
    pub project: Option<Label>,
    pub account: Option<Label>,
}

pub fn target(
    value: &str,
    guard: bool,
    observations: &[Observation],
) -> Result<HoldTarget, HoldError> {
    if value.is_empty() || value.starts_with('-') || value.chars().any(char::is_control) {
        return Err(HoldError::Invalid);
    }
    let text = Text::new(value).map_err(|_| HoldError::Invalid)?;
    if text.as_str() != value {
        return Err(HoldError::Invalid);
    }
    let (project, account) = if guard {
        let (key, val) = value.split_once(':').unwrap_or_default();
        match key {
            "project" => (Some(Label::new(val).map_err(|_| HoldError::Invalid)?), None),
            "account" => (None, Some(Label::new(val).map_err(|_| HoldError::Invalid)?)),
            _ => (None, None),
        }
    } else {
        let app_id = value.parse::<u32>().ok();
        let observed = observations
            .iter()
            .find(|row| row.lane.name == value || app_id.is_some_and(|id| row.lane.id == Some(id)));
        let project = observed
            .and_then(|row| row.lane.project.as_deref())
            .and_then(|label| Label::new(label).ok())
            .or_else(|| Label::new(value).ok());
        let text = match observed {
            Some(row) => Text::new(&row.lane.name).map_err(|_| HoldError::Invalid)?,
            None => text,
        };
        return Ok(HoldTarget {
            target: text,
            project,
            account: None,
        });
    };
    Ok(HoldTarget {
        target: text,
        project,
        account,
    })
}

pub struct RoutingHolds<'a> {
    pub panel: &'a HoldPanel,
    pub lane: &'a Label,
}

impl HoldSource for RoutingHolds<'_> {
    fn project(&self, project: &Label, now: u64) -> Option<Block> {
        self.find(now, |row| {
            row.project.as_ref() == Some(project) || row.target.as_str() == self.lane.as_str()
        })
    }

    fn account(&self, account: &Label, now: u64) -> Option<Block> {
        self.find(now, |row| row.account.as_ref() == Some(account))
    }
}

impl RoutingHolds<'_> {
    fn find(&self, now: u64, matches: impl Fn(&HoldRecord) -> bool) -> Option<Block> {
        self.panel
            .rows
            .iter()
            .map(|row| &row.hold)
            .find(|row| row.until.is_none_or(|at| at > now) && matches(row))
            .map(|row| Block {
                reason: row.reason.clone(),
                until: row.until,
            })
    }
}
