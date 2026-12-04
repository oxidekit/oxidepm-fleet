use std::io::Write;
use std::path::Path;

use clap::Args;
use fleet_types::{Activity, Label};
use fleetd::presence::{BeatInput, ParticipantId, Presence, Registry};

#[derive(Args)]
pub struct BeatArgs {
    #[arg(long)]
    host: Label,
    #[arg(long)]
    lane: Label,
    #[arg(long)]
    participant: Label,
    #[arg(long, value_parser = activity)]
    state: Activity,
    #[arg(long)]
    model: Option<Label>,
    #[arg(long)]
    workflow: Option<Label>,
    #[arg(long, requires = "workflow")]
    workflow_started_at: Option<u64>,
}

fn activity(value: &str) -> Result<Activity, &'static str> {
    match value {
        "idle" => Ok(Activity::Idle),
        "busy" => Ok(Activity::Busy),
        "waiting-input" | "waiting_input" => Ok(Activity::WaitingInput),
        "unknown" => Ok(Activity::Unknown),
        _ => Err("invalid activity"),
    }
}

pub(super) fn beat(
    args: BeatArgs,
    root: &Path,
    now: u64,
    mut output: impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let presence = Presence::open(root, Registry::load(root)?)?;
    let sequence = presence.beat(
        BeatInput {
            id: ParticipantId {
                host: args.host,
                lane: args.lane,
                participant: args.participant,
            },
            state: args.state,
            model: args.model,
            workflow: args.workflow,
            workflow_started_at: args.workflow_started_at,
        },
        now,
    )?;
    writeln!(output, "{sequence}")?;
    Ok(())
}
