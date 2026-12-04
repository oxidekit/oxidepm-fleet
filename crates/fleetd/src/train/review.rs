use std::collections::BTreeMap;

use fleet_types::{BatchMember, Label, ScopePath};
use serde::Deserialize;

use super::TrainError;

/// Recorded branch and check evidence for a single integration snapshot.
pub trait ReviewSource {
    fn project(&self) -> &Label;
    fn integration_ref(&self) -> &ScopePath;
    fn integration_tip(&self) -> &Label;
    fn branch(&self, lane: &Label) -> Option<&Branch>;
    fn batch_check(&self, base: &Label, members: &[BatchMember]) -> Option<&CheckResult>;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewHistory {
    project: Label,
    integration_ref: ScopePath,
    integration_tip: Label,
    branches: Vec<Branch>,
    #[serde(default)]
    checks: Vec<BatchCheck>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Branch {
    pub lane: Label,
    pub branch: ScopePath,
    pub tip: Option<Label>,
    pub review: Option<ReviewRef>,
    pub integrated_revision: Option<Label>,
    pub clean: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewRef {
    pub name: ScopePath,
    pub tip: Label,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchCheck {
    base: Label,
    members: Vec<BatchMember>,
    outcome: CheckOutcome,
    evidence: Label,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    Passed,
    Failed,
}

pub struct CheckResult {
    pub outcome: CheckOutcome,
    pub evidence: Label,
}

pub struct FixtureReviewSource {
    project: Label,
    integration_ref: ScopePath,
    integration_tip: Label,
    branches: BTreeMap<Label, Branch>,
    checks: BTreeMap<Label, BTreeMap<Vec<BatchMember>, CheckResult>>,
}

impl FixtureReviewSource {
    pub fn new(history: ReviewHistory) -> Result<Self, TrainError> {
        let mut branches = BTreeMap::new();
        for branch in history.branches {
            if branches.insert(branch.lane.clone(), branch).is_some() {
                return Err(TrainError::Review);
            }
        }
        let mut checks = BTreeMap::<_, BTreeMap<_, _>>::new();
        for check in history.checks {
            if check.members.is_empty() {
                return Err(TrainError::Review);
            }
            let result = CheckResult {
                outcome: check.outcome,
                evidence: check.evidence,
            };
            if checks
                .entry(check.base)
                .or_default()
                .insert(check.members, result)
                .is_some()
            {
                return Err(TrainError::Review);
            }
        }
        Ok(Self {
            project: history.project,
            integration_ref: history.integration_ref,
            integration_tip: history.integration_tip,
            branches,
            checks,
        })
    }
}

impl ReviewSource for FixtureReviewSource {
    fn project(&self) -> &Label {
        &self.project
    }

    fn integration_ref(&self) -> &ScopePath {
        &self.integration_ref
    }

    fn integration_tip(&self) -> &Label {
        &self.integration_tip
    }

    fn branch(&self, lane: &Label) -> Option<&Branch> {
        self.branches.get(lane)
    }

    fn batch_check(&self, base: &Label, members: &[BatchMember]) -> Option<&CheckResult> {
        self.checks.get(base)?.get(members)
    }
}
