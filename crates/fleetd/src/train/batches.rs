use fleet_types::{BatchMember, Label, MergeProposal, MergeStep};
use serde::Serialize;

use super::{CheckOutcome, ReviewSource};

#[derive(Serialize)]
pub struct Batch {
    pub members: Vec<BatchMember>,
    #[serde(flatten)]
    pub state: BatchState,
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BatchState {
    AwaitingCheck,
    Passed {
        evidence: Label,
    },
    Failed {
        evidence: Label,
    },
    Split {
        evidence: Label,
        children: Vec<Batch>,
    },
}

pub(super) fn evaluate(
    review: &impl ReviewSource,
    steps: &[MergeStep],
    proposal: &mut Option<MergeProposal>,
) -> Batch {
    let members: Vec<_> = steps.iter().map(|step| step.member.clone()).collect();
    let state = match review.batch_check(review.integration_tip(), &members) {
        None => BatchState::AwaitingCheck,
        Some(check) => {
            let evidence = check.evidence.clone();
            match check.outcome {
                CheckOutcome::Passed => {
                    proposal.get_or_insert_with(|| MergeProposal {
                        project: review.project().clone(),
                        integration_ref: review.integration_ref().clone(),
                        base: review.integration_tip().clone(),
                        batch_evidence: evidence.clone(),
                        steps: steps.to_vec(),
                    });
                    BatchState::Passed { evidence }
                }
                CheckOutcome::Failed if steps.len() > 1 => {
                    let (first, second) = steps.split_at(steps.len() / 2);
                    BatchState::Split {
                        evidence,
                        children: vec![
                            evaluate(review, first, proposal),
                            evaluate(review, second, proposal),
                        ],
                    }
                }
                CheckOutcome::Failed => BatchState::Failed { evidence },
            }
        }
    };
    Batch { members, state }
}
