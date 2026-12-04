mod batches;
mod review;

pub use batches::{Batch, BatchState};
pub use review::{
    Branch, CheckOutcome, CheckResult, FixtureReviewSource, ReviewHistory, ReviewRef, ReviewSource,
};

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU16;

use fleet_store::Store;
use fleet_types::{BatchMember, GateKey, Label, MergeProposal, MergeStep, ScopePath, Verdict};
use serde::{Deserialize, Serialize};

use crate::areas::{AreaError, Areas};

#[derive(Debug, thiserror::Error)]
pub enum TrainError {
    #[error(transparent)]
    Areas(#[from] AreaError),
    #[error("the plan queue contains a duplicate lane")]
    DuplicateLane,
    #[error("recorded appliers share an area")]
    ActiveOverlap,
    #[error("invalid recorded review history")]
    Review,
    #[error(transparent)]
    Store(#[from] fleet_store::StoreError),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub applier_slots: u16,
    pub batch_size: NonZeroU16,
    pub areas: BTreeMap<Label, Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub lane: Label,
    pub roadmap_order: u64,
    pub paths: Vec<ScopePath>,
    pub phase: Phase,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Phase {
    Ready,
    Applying,
    Finished { revision: Label },
}

#[derive(Serialize)]
pub struct Report {
    pub free_slots: usize,
    pub queue: Vec<QueueEntry>,
    pub batches: Vec<Batch>,
    pub proposal: Option<MergeProposal>,
}

#[derive(Serialize)]
pub struct QueueEntry {
    pub lane: Label,
    pub areas: BTreeSet<Label>,
    #[serde(flatten)]
    pub state: QueueState,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum QueueState {
    Applying,
    Offered,
    Waiting { reason: WaitReason },
    Integrated,
    Batching,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitReason {
    NoSlots,
    AreaBusy { areas: Vec<Label> },
    UnmappedArea,
    UnknownActiveArea,
    BranchUnavailable,
    BranchMoved,
    ReviewUnavailable,
    WorktreeUnconfirmed,
    AwaitingVerdict,
    GateHeld,
}

pub fn plan(
    store: &Store,
    config: &Config,
    plans: &[Plan],
    review: &impl ReviewSource,
) -> Result<Report, TrainError> {
    let areas = Areas::compile(&config.areas)?;
    let mut scoped = Vec::new();
    let mut lanes = BTreeSet::new();
    let mut active = 0;
    let mut active_unmapped = false;
    let mut locked = BTreeSet::new();
    for plan in plans {
        if !lanes.insert(&plan.lane) {
            return Err(TrainError::DuplicateLane);
        }
        let scope = areas.matching(&plan.paths);
        if matches!(plan.phase, Phase::Applying) {
            active += 1;
            if let Some(scope) = &scope {
                if !locked.is_disjoint(scope) {
                    return Err(TrainError::ActiveOverlap);
                }
                locked.extend(scope.iter().cloned());
            } else {
                active_unmapped = true;
            }
        }
        scoped.push((plan, scope));
    }
    scoped.sort_unstable_by(|(a, _), (b, _)| {
        a.roadmap_order
            .cmp(&b.roadmap_order)
            .then_with(|| a.lane.cmp(&b.lane))
    });

    let free_slots = usize::from(config.applier_slots).saturating_sub(active);
    let mut available = free_slots;
    let mut queue = Vec::new();
    let mut steps = Vec::new();
    for (plan, scope) in scoped {
        let state = match &plan.phase {
            Phase::Applying => QueueState::Applying,
            Phase::Ready => {
                offer_slot(scope.as_ref(), &mut locked, &mut available, active_unmapped)
            }
            Phase::Finished { revision } => {
                finished(store, review, &plan.lane, revision, &mut steps)?
            }
        };
        queue.push(QueueEntry {
            lane: plan.lane.clone(),
            areas: scope.unwrap_or_default(),
            state,
        });
    }

    let mut proposal = None;
    let batches = steps
        .chunks(usize::from(config.batch_size.get()))
        .map(|steps| batches::evaluate(review, steps, &mut proposal))
        .collect();
    Ok(Report {
        free_slots,
        queue,
        batches,
        proposal,
    })
}

fn offer_slot(
    scope: Option<&BTreeSet<Label>>,
    locked: &mut BTreeSet<Label>,
    available: &mut usize,
    active_unmapped: bool,
) -> QueueState {
    let reason = match scope {
        None => WaitReason::UnmappedArea,
        Some(_) if active_unmapped => WaitReason::UnknownActiveArea,
        Some(_) if *available == 0 => WaitReason::NoSlots,
        Some(scope) if !locked.is_disjoint(scope) => WaitReason::AreaBusy {
            areas: locked.intersection(scope).cloned().collect(),
        },
        Some(scope) => {
            locked.extend(scope.iter().cloned());
            *available -= 1;
            return QueueState::Offered;
        }
    };
    QueueState::Waiting { reason }
}

fn finished(
    store: &Store,
    review: &impl ReviewSource,
    lane: &Label,
    revision: &Label,
    steps: &mut Vec<MergeStep>,
) -> Result<QueueState, TrainError> {
    let waiting = |reason| Ok(QueueState::Waiting { reason });
    let Some(branch) = review.branch(lane) else {
        return waiting(WaitReason::BranchUnavailable);
    };
    if branch.integrated_revision.as_ref() == Some(revision) {
        return Ok(QueueState::Integrated);
    }
    match &branch.tip {
        None => return waiting(WaitReason::BranchUnavailable),
        Some(tip) if tip != revision => return waiting(WaitReason::BranchMoved),
        Some(_) => (),
    }
    let Some(review_ref) = branch.review.as_ref().filter(|r| &r.tip == revision) else {
        return waiting(WaitReason::ReviewUnavailable);
    };
    if branch.clean != Some(true) {
        return waiting(WaitReason::WorktreeUnconfirmed);
    }

    let key = GateKey {
        project: review.project().clone(),
        lane: lane.clone(),
        revision: revision.clone(),
    };
    let Some(gate) = store.gate(&key)? else {
        return waiting(WaitReason::AwaitingVerdict);
    };
    let evidence = match (gate.verdict, gate.evidence) {
        (Some(Verdict::Merge), Some(evidence)) => evidence,
        (Some(Verdict::Hold), _) => return waiting(WaitReason::GateHeld),
        _ => return waiting(WaitReason::AwaitingVerdict),
    };
    steps.push(MergeStep {
        member: BatchMember {
            lane: key.lane,
            revision: key.revision,
        },
        branch: branch.branch.clone(),
        review_ref: review_ref.name.clone(),
        gate_evidence: evidence,
    });
    Ok(QueueState::Batching)
}

#[cfg(test)]
mod tests;
