use std::collections::{BTreeMap, BTreeSet};

use fleet_types::{Hex, Label, ScopePath};
use serde::{Deserialize, Serialize};

use super::Condition;

type DiffId = Hex<32>;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct HoldProposal {
    pub lane: Label,
    pub branch: ScopePath,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    Rejected {
        lane: Label,
        branch: ScopePath,
        attempt: Label,
    },
    Requeued {
        lane: Label,
        branch: ScopePath,
        attempt: Label,
    },
    Merged {
        lane: Label,
        branch: ScopePath,
        diff: DiffId,
    },
    Reverted {
        diff: DiffId,
    },
}

#[derive(Default)]
pub(super) struct Loops {
    lanes: BTreeMap<HoldProposal, Attempts>,
    diffs: BTreeMap<DiffId, DiffHistory>,
}

#[derive(Default)]
struct Attempts {
    seen: BTreeSet<Label>,
    rejected: u32,
}

#[derive(Default)]
struct DiffHistory {
    current_merge: Option<HoldProposal>,
    reverts: u8,
    hold: Option<HoldProposal>,
}

impl Loops {
    pub(super) fn record(&mut self, event: &Event) {
        match event {
            Event::Rejected {
                lane,
                branch,
                attempt,
            }
            | Event::Requeued {
                lane,
                branch,
                attempt,
            } => {
                let target = HoldProposal {
                    lane: lane.clone(),
                    branch: branch.clone(),
                };
                let attempts = self.lanes.entry(target).or_default();
                if attempts.seen.insert(attempt.clone()) {
                    attempts.rejected = attempts.rejected.saturating_add(1);
                }
            }
            Event::Merged { lane, branch, diff } => {
                let target = HoldProposal {
                    lane: lane.clone(),
                    branch: branch.clone(),
                };
                if let Some(attempts) = self.lanes.get_mut(&target) {
                    attempts.rejected = 0;
                }
                self.diffs
                    .entry(*diff)
                    .or_default()
                    .current_merge
                    .get_or_insert(target);
            }
            Event::Reverted { diff } => {
                if let Some(history) = self.diffs.get_mut(diff) {
                    if let Some(target) = history.current_merge.take() {
                        history.reverts = history.reverts.saturating_add(1);
                        if history.reverts >= 2 {
                            history.hold.get_or_insert(target);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn active(&self, threshold: u32) -> impl Iterator<Item = Condition> + '_ {
        let rejections = self
            .lanes
            .iter()
            .filter(move |(_, attempts)| attempts.rejected >= threshold)
            .map(|(hold, _)| Condition::RejectionLoop { hold: hold.clone() });
        let reverts = self.diffs.iter().filter_map(|(diff, history)| {
            history.hold.as_ref().map(|hold| Condition::RevertLoop {
                diff: *diff,
                hold: hold.clone(),
            })
        });
        rejections.chain(reverts)
    }
}
