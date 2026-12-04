use std::io::Write;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use fleet_store::{Store, StoreError};
use fleet_types::{GateKey, GateProof, GateRecord, Label, Verdict};
use fleetd::gate::{Diff, Policy};

#[derive(Subcommand)]
pub enum GateCommand {
    /// Classify and record a fixture diff summary.
    Assess {
        #[arg(long)]
        fixture: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Record a local check result and its evidence reference.
    Verdict {
        #[command(flatten)]
        revision: RevisionArgs,
        #[arg(long)]
        evidence: Label,
        #[arg(long)]
        checker: Vec<Label>,
        #[arg(long)]
        checks_passed: bool,
        #[arg(long)]
        verdict: Decision,
        #[arg(long)]
        json: bool,
    },
    /// Show the recorded gate for a revision.
    Show {
        #[command(flatten)]
        revision: RevisionArgs,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
pub struct RevisionArgs {
    #[arg(long)]
    project: Label,
    #[arg(long)]
    lane: Label,
    #[arg(long)]
    revision: Label,
}

impl From<RevisionArgs> for GateKey {
    fn from(args: RevisionArgs) -> Self {
        Self {
            project: args.project,
            lane: args.lane,
            revision: args.revision,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Decision {
    Merge,
    Hold,
}

impl GateCommand {
    pub(super) fn access(&self) -> super::Access {
        match self {
            Self::Assess { .. } | Self::Verdict { .. } => super::Access::Write,
            Self::Show { .. } => super::Access::Read,
        }
    }
}

pub(super) fn run(
    command: GateCommand,
    root: &Path,
    store: &mut Store,
    now: u64,
    mut output: impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let (record, json) = match command {
        GateCommand::Assess { fixture, json } => {
            let diff: Diff = serde_json::from_slice(&fleet_client::read_fixture(&fixture)?)
                .map_err(|_| "invalid diff summary")?;
            let policy = Policy::load(root, &diff.key.project)?;
            (store.assess_gate(policy.classify(diff)?, now)?, json)
        }
        GateCommand::Verdict {
            revision,
            evidence,
            checker,
            checks_passed,
            verdict,
            json,
        } => {
            let verdict = match verdict {
                Decision::Merge => Verdict::Merge,
                Decision::Hold => Verdict::Hold,
            };
            let proof = GateProof {
                evidence,
                checkers: checker,
                checks_passed,
                verdict,
            };
            (
                store.record_gate_verdict(&revision.into(), proof, now)?,
                json,
            )
        }
        GateCommand::Show { revision, json } => (
            store
                .gate(&revision.into())?
                .ok_or(StoreError::GateUnavailable)?,
            json,
        ),
    };
    render(&record, json, &mut output)?;
    Ok(())
}

fn render(
    record: &GateRecord,
    json: bool,
    output: &mut impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    if json {
        serde_json::to_writer(&mut *output, record)?;
        writeln!(output)?;
    } else {
        let assessment = &record.assessment;
        writeln!(
            output,
            "{}/{} at {}: {:?}, {:?}",
            assessment.key.project,
            assessment.key.lane,
            assessment.key.revision,
            assessment.tier,
            assessment.required
        )?;
        if record.sampled {
            writeln!(output, "Selected for the low-tier sample")?;
        }
        match (record.verdict, &record.evidence) {
            (Some(verdict), Some(evidence)) => writeln!(
                output,
                "{verdict:?}, check {}, evidence {evidence}",
                record.round
            )?,
            _ => writeln!(output, "Awaiting evidence")?,
        }
    }
    Ok(())
}
