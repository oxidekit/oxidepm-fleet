use std::io::Write;
use std::path::PathBuf;

use clap::Args;
use fleetd::watchers::{replay, History};

#[derive(Args)]
pub struct WatchArgs {
    /// Recorded project, queue, branch and status history.
    #[arg(long)]
    fixture: PathBuf,
}

pub(super) fn run(
    args: WatchArgs,
    mut output: impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let history: History = serde_json::from_slice(&fleet_client::read_fixture(&args.fixture)?)
        .map_err(|_| "invalid watcher fixture")?;
    serde_json::to_writer_pretty(&mut output, &replay(&history)?)?;
    writeln!(output)?;
    Ok(())
}
