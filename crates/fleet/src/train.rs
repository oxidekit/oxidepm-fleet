use std::io::Write;
use std::path::PathBuf;

use clap::Subcommand;
use fleet_store::Store;
use fleet_types::ProposalId;
use fleetd::train::{self, Config, FixtureReviewSource, Plan, Report, ReviewHistory};
use serde::{Deserialize, Serialize};

#[derive(Subcommand)]
pub enum TrainCommand {
    /// Plan from recorded lanes and store any eligible merge proposal.
    Plan {
        #[arg(long)]
        fixture: PathBuf,
    },
    /// Read a stored merge proposal by identifier.
    Show { id: ProposalId },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    config: Config,
    plans: Vec<Plan>,
    review: ReviewHistory,
}

#[derive(Serialize)]
struct PlanResult {
    #[serde(flatten)]
    report: Report,
    proposal_id: Option<ProposalId>,
}

impl TrainCommand {
    pub(super) fn access(&self) -> super::Access {
        match self {
            Self::Plan { .. } => super::Access::Write,
            Self::Show { .. } => super::Access::Read,
        }
    }
}

pub(super) fn run(
    command: TrainCommand,
    store: &Store,
    mut output: impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        TrainCommand::Plan { fixture } => {
            let fixture: Fixture = serde_json::from_slice(&fleet_client::read_fixture(&fixture)?)
                .map_err(|_| "invalid merge train fixture")?;
            let review = FixtureReviewSource::new(fixture.review)?;
            let report = train::plan(store, &fixture.config, &fixture.plans, &review)?;
            let proposal_id = report
                .proposal
                .as_ref()
                .map(|proposal| store.record_merge_proposal(proposal))
                .transpose()?;
            serde_json::to_writer_pretty(
                &mut output,
                &PlanResult {
                    report,
                    proposal_id,
                },
            )?;
        }
        TrainCommand::Show { id } => {
            let proposal = store
                .merge_proposal(id)?
                .ok_or("merge proposal is unavailable")?;
            serde_json::to_writer_pretty(&mut output, &proposal)?;
        }
    }
    writeln!(output)?;
    Ok(())
}
