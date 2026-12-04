mod backstop;
mod loops;
mod reconcile;

use std::collections::BTreeSet;
use std::num::{NonZeroU32, NonZeroU64};

use fleet_types::{Hex, Label};
use serde::{Deserialize, Serialize};

use backstop::Backstop;
pub use backstop::QueueHealth;
use loops::Loops;
pub use loops::{Event, HoldProposal};
pub use reconcile::{
    Detail, Evidence, Freshness, GitState, Integration, Issue, LaneReport, LaneSources, Recorded,
    Source, Status,
};

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("history timestamps go backwards")]
    TimeOrder,
    #[error("a lane source is newer than its history frame")]
    FutureSource,
    #[error("a history frame contains a duplicate lane")]
    DuplicateLane,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub plans_per_slot: NonZeroU32,
    pub planner_idle_secs: NonZeroU64,
    pub loop_attempts: NonZeroU32,
    pub stale_after_secs: NonZeroU64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub project: Label,
    pub policy: Policy,
    pub frames: Vec<Frame>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub at: u64,
    pub free_slots: u16,
    pub ready_plans: u32,
    #[serde(default)]
    pub planner_ran: bool,
    #[serde(default)]
    pub events: Vec<Event>,
    #[serde(default)]
    pub lanes: Vec<LaneSources>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Condition {
    PlanQueueShort,
    PlannerIdle,
    RejectionLoop { hold: HoldProposal },
    RevertLoop { diff: Hex<32>, hold: HoldProposal },
    Reconciliation { lane: Label, issue: Issue },
}

#[derive(Serialize)]
pub struct Replay<'a> {
    pub project: &'a Label,
    pub frames: Vec<FrameReport<'a>>,
    pub active: BTreeSet<Condition>,
}

#[derive(Serialize)]
pub struct FrameReport<'a> {
    pub at: u64,
    pub queue: QueueHealth,
    pub lanes: Vec<LaneReport<'a>>,
    pub raised: Vec<Condition>,
    pub cleared: Vec<Condition>,
}

pub fn replay(history: &History) -> Result<Replay<'_>, ReplayError> {
    let mut frames = Vec::new();
    let mut active = BTreeSet::new();
    let mut last = history.frames.first().map_or(0, |frame| frame.at);
    let mut backstop = Backstop::new(last);
    let mut loops = Loops::default();
    for frame in &history.frames {
        if frame.at < last {
            return Err(ReplayError::TimeOrder);
        }
        last = frame.at;

        let (queue, signals) = backstop.observe(
            &history.policy,
            frame.at,
            frame.free_slots,
            frame.ready_plans,
            frame.planner_ran,
        );
        let mut current: BTreeSet<_> = signals.collect();
        for event in &frame.events {
            loops.record(event);
        }
        current.extend(loops.active(history.policy.loop_attempts.get()));

        let mut lanes = Vec::new();
        let mut seen = BTreeSet::new();
        for source in &frame.lanes {
            if !seen.insert(&source.lane) {
                return Err(ReplayError::DuplicateLane);
            }
            let lane = reconcile::compare(source, frame.at, history.policy.stale_after_secs.get())?;
            current.extend(lane.issues.iter().map(|detail| Condition::Reconciliation {
                lane: source.lane.clone(),
                issue: detail.issue,
            }));
            lanes.push(lane);
        }
        lanes.sort_unstable_by(|a, b| a.lane.cmp(b.lane));
        frames.push(FrameReport {
            at: frame.at,
            queue,
            lanes,
            raised: current.difference(&active).cloned().collect(),
            cleared: active.difference(&current).cloned().collect(),
        });
        active = current;
    }
    Ok(Replay {
        project: &history.project,
        frames,
        active,
    })
}
