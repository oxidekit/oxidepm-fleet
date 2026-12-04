use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

use crate::{Label, RequiredGate, Tier, Verdict};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GateKey {
    pub project: Label,
    pub lane: Label,
    pub revision: Label,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GateAssessment {
    pub key: GateKey,
    pub author: Label,
    pub tier: Tier,
    pub required: RequiredGate,
    pub sample_every: NonZeroU32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GateRecord {
    pub assessment: GateAssessment,
    pub sampled: bool,
    pub sampling_interval: u32,
    pub round: u32,
    pub verdict: Option<Verdict>,
    pub evidence: Option<Label>,
    pub checks_passed: Option<bool>,
    pub checkers: Vec<Label>,
}

pub struct GateProof {
    pub evidence: Label,
    pub checkers: Vec<Label>,
    pub checks_passed: bool,
    pub verdict: Verdict,
}
