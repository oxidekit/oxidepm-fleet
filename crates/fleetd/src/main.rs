include!("../../../platform.rs");

use std::num::NonZeroU64;
use std::time::Duration;

use clap::Parser;
use fleet_store::{Store, StoreSettings};
use fleetd::{fleet_home, presence::SessionRegistry, unix_now};

#[derive(Parser)]
struct Args {
    /// Refresh the local session registry once and exit.
    #[arg(long)]
    once: bool,
    /// Seconds between local session refreshes.
    #[arg(long, default_value = "5")]
    interval_secs: NonZeroU64,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    match run(Args::parse()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Fleet: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    let root = fleet_home()?;
    let mut store = Store::open(&root, StoreSettings::default())?;
    let mut registry = SessionRegistry::open(&root)?;
    let mut timer = tokio::time::interval(Duration::from_secs(args.interval_secs.get()));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let now = unix_now()?;
        fleetd::holds::refresh_core(&root, &mut store, now)?;
        registry.refresh(&mut store, now)?;
        if args.once {
            return Ok(());
        }
    }
}
