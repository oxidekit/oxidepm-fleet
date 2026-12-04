use serde::{Deserialize, Serialize};

use crate::{Hex, Label, ScopePath};

pub type ProposalId = Hex<32>;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchMember {
    pub lane: Label,
    pub revision: Label,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MergeStep {
    pub member: BatchMember,
    pub branch: ScopePath,
    pub review_ref: ScopePath,
    pub gate_evidence: Label,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MergeProposal {
    pub project: Label,
    pub integration_ref: ScopePath,
    pub base: Label,
    pub batch_evidence: Label,
    pub steps: Vec<MergeStep>,
}
