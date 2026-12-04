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

#[derive(clap::Subcommand)]
pub enum IdentityCommand {
    /// Compare a JSON pointer from a private Fleet fixture.
    Check {
        #[arg(long)]
        account: Label,
        file: std::path::PathBuf,
        pointer: String,
        #[arg(long)]
        record: bool,
    },
}

impl IdentityCommand {
    pub(super) fn access(&self) -> super::Access {
        match self {
            Self::Check { record: true, .. } => super::Access::Write,
            Self::Check { record: false, .. } => super::Access::Read,
        }
    }
}

pub(super) fn identity(
    command: IdentityCommand,
    root: &Path,
    now: u64,
    mut out: impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let IdentityCommand::Check {
        account,
        file,
        pointer,
        record,
    } = command;
    let result =
        fleetd::presence::check_fixture_identity(root, &account, &file, &pointer, now, record)?;
    writeln!(out, "{}", identity_name(result))?;
    Ok(())
}

fn identity_name(result: fleet_types::IdentityResult) -> &'static str {
    match result {
        fleet_types::IdentityResult::Match => "match",
        fleet_types::IdentityResult::Mismatch => "mismatch",
        fleet_types::IdentityResult::Unknown => "unknown",
    }
}

pub(super) fn sessions(
    store: &fleet_store::Store,
    now: u64,
    json: bool,
    mut output: impl Write,
) -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    let (records, now) = store.sessions(now)?;
    let rows: Vec<_> = records.iter().map(|record| record.view(now, 600)).collect();
    let mut mismatch = false;
    for row in &rows {
        if row.identity == fleet_types::IdentityResult::Mismatch {
            mismatch = true;
            if json {
                eprintln!(
                    "IDENTITY MISMATCH: lane {} participant {}",
                    row.lane, row.participant
                );
            } else {
                writeln!(
                    output,
                    "IDENTITY MISMATCH: lane {} participant {}",
                    row.lane, row.participant
                )?;
            }
        }
    }
    if json {
        serde_json::to_writer(&mut output, &rows)?;
        writeln!(output)?;
    } else {
        for row in rows {
            writeln!(
                output,
                "{}/{} {}: {:?} (state {}s, heartbeat {}{})",
                row.host,
                row.lane,
                row.participant,
                row.state,
                row.state_age,
                display_age(row.heartbeat_age),
                if row.stale { ", stale" } else { "" }
            )?;
            writeln!(
                output,
                "  model {} · workflow {} ({}) · identity {} ({}, checked {})",
                row.model.map_or("unknown", Label::as_str),
                row.workflow.map_or("unknown", Label::as_str),
                display_age(row.workflow_age),
                identity_name(row.identity),
                row.account_label.as_str(),
                display_age(row.identity_checked_at.map(|at| now.saturating_sub(at)))
            )?;
            writeln!(
                output,
                "  quota 5h {} ({}) · 7d {} ({})",
                display_meter(&row.meters.hours_5),
                display_age(row.meters.hours_5.age_secs),
                display_meter(&row.meters.days_7),
                display_age(row.meters.days_7.age_secs)
            )?;
            if let Some(process) = row.process {
                writeln!(
                    output,
                    "  process {:?} (sample {}s{}, output {}, stuck {})",
                    process.state,
                    process.age_secs,
                    if process.stale { ", stale" } else { "" },
                    display_age(process.last_output_age),
                    process.stuck
                )?;
            } else {
                writeln!(output, "  process unknown")?;
            }
            if !row.flags.is_empty() {
                writeln!(output, "  {}", row.flags.join(", "))?;
            }
        }
    }
    Ok(std::process::ExitCode::from(if mismatch { 3 } else { 0 }))
}

fn display_meter(meter: &fleet_types::MeterRow) -> String {
    meter.used_pct.map_or_else(
        || meter.status.into(),
        |used| format!("{used}% {}", meter.status),
    )
}

fn display_age(value: Option<u64>) -> String {
    value.map_or_else(|| "unknown".into(), |age| format!("{age}s"))
}
