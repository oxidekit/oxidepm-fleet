use fleet_types::{CostClass, Label, MeterWindow, Text};
use serde::Serialize;

use super::{config::Preference, Config};

pub struct Request<'a> {
    pub project: &'a Label,
    pub capabilities: &'a [Label],
    pub cost_max: CostClass,
}

#[derive(Clone, Debug)]
pub struct Sticky {
    pub agent: Label,
    pub chosen_at: u64,
}

#[derive(Clone, Copy)]
pub enum Meter {
    Unknown,
    Fresh(f64),
    Stale(Option<f64>),
}

pub trait MeterSource {
    fn meter(&self, account: &Label, window: MeterWindow, now: u64) -> Meter;
}

pub struct NoMeters;

impl MeterSource for NoMeters {
    fn meter(&self, _: &Label, _: MeterWindow, _: u64) -> Meter {
        Meter::Unknown
    }
}

#[derive(Clone, Debug)]
pub struct Block {
    pub reason: Text<256>,
    pub until: Option<u64>,
}

pub trait HoldSource {
    fn project(&self, project: &Label, now: u64) -> Option<Block>;
    fn account(&self, account: &Label, now: u64) -> Option<Block>;
}

pub struct NoHolds;

impl HoldSource for NoHolds {
    fn project(&self, _: &Label, _: u64) -> Option<Block> {
        None
    }
    fn account(&self, _: &Label, _: u64) -> Option<Block> {
        None
    }
}

#[derive(Debug, Serialize)]
pub struct Explanation {
    pub agent: Label,
    pub eligible: bool,
    pub selected: bool,
    pub reasons: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct Decision {
    pub chosen: Option<Label>,
    pub reason: String,
    pub until: Option<u64>,
    pub explain: Vec<Explanation>,
}

pub fn decide(
    config: &Config,
    request: Request<'_>,
    meters: &impl MeterSource,
    holds: &impl HoldSource,
    sticky: Option<&Sticky>,
    now: u64,
) -> Decision {
    let Some(allowed) = config.projects.get(request.project) else {
        return Decision {
            chosen: None,
            reason: "unknown project".into(),
            until: None,
            explain: Vec::new(),
        };
    };
    let project_hold = active(holds.project(request.project, now), now);
    let mut explain = Vec::with_capacity(allowed.len());
    let mut first_block = None;
    for id in allowed.iter() {
        let agent = &config.agents[id];
        let mut line = Explanation {
            agent: id.clone(),
            eligible: false,
            selected: false,
            reasons: Vec::new(),
        };
        if !request
            .capabilities
            .iter()
            .all(|required| agent.capabilities.contains(required))
        {
            line.reasons.push("missing capability");
        } else if agent.cost_class > request.cost_max {
            line.reasons.push("cost limit");
        } else if let Some(block) = &project_hold {
            line.reasons.push("project held");
            first_block.get_or_insert_with(|| block.clone());
        } else if let Some(block) = active(holds.account(&agent.account, now), now) {
            line.reasons.push("account held");
            first_block.get_or_insert(block);
        } else {
            line.eligible = true;
            for window in [MeterWindow::Hours5, MeterWindow::Days7] {
                let used = match meters.meter(&agent.account, window, now) {
                    Meter::Unknown => {
                        if !line.reasons.contains(&"quota unknown") {
                            line.reasons.push("quota unknown");
                        }
                        None
                    }
                    Meter::Fresh(used) => Some(used),
                    Meter::Stale(used) => {
                        if !line.reasons.contains(&"quota stale") {
                            line.reasons.push("quota stale");
                        }
                        line.eligible &= config.settings.allow_stale_meters;
                        used
                    }
                };
                if used.is_some_and(|pct| pct >= f64::from(config.settings.low_quota_pct)) {
                    if !line.reasons.contains(&"quota limit") {
                        line.reasons.push("quota limit");
                    }
                    line.eligible = false;
                }
            }
            if line.reasons.is_empty() {
                line.reasons.push("eligible");
            }
        }
        explain.push(line);
    }
    let eligible = || explain.iter().filter(|line| line.eligible);
    let retained = sticky.filter(|choice| {
        choice.chosen_at <= now
            && now - choice.chosen_at < config.settings.sticky_secs
            && eligible().any(|line| line.agent == choice.agent)
    });
    let choice = retained
        .map(|choice| &choice.agent)
        .or_else(|| match config.settings.prefer {
            Preference::Cheapest => eligible()
                .min_by_key(|line| config.agents[&line.agent].cost_class)
                .map(|line| &line.agent),
            Preference::First => eligible().next().map(|line| &line.agent),
        })
        .cloned();
    let mut until = None;
    let reason = if let Some(agent) = &choice {
        let reason = if retained.is_some() {
            "sticky"
        } else {
            "selected"
        };
        if let Some(line) = explain.iter_mut().find(|line| line.agent == *agent) {
            line.selected = true;
            line.reasons.push(reason);
        }
        reason.into()
    } else if let Some(block) = project_hold.or(first_block) {
        until = block.until;
        block.reason.as_str().replace('\n', " ")
    } else {
        "no eligible agent".into()
    };
    Decision {
        chosen: choice,
        reason,
        until,
        explain,
    }
}

fn active(block: Option<Block>, now: u64) -> Option<Block> {
    block.filter(|block| block.until.is_none_or(|until| until > now))
}
