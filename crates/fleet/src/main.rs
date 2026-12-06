include!("../../../platform.rs");

mod federation;
mod gate;
mod handoff;
mod handoff_bundle;
mod hold;
mod mailbox;
mod presence;
mod report;
mod route;
mod train;
mod watchers;
mod web;

use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{error::ErrorKind, Parser, Subcommand};
use fleet_store::{Store, StoreSettings};
use fleet_types::LaneId;
use fleetd::{fleet_home, unix_now};

use mailbox::MessageCommand;

#[derive(Parser)]
#[command(version, about = "Local OxidePM Fleet tools")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Emit the prepared read-only federation snapshot.
    Export,
    /// Manage local federation identity and read peer status.
    Hosts {
        #[command(subcommand)]
        command: federation::HostsCommand,
    },
    /// Offer or approve scoped work between enrolled hosts.
    Handoff {
        #[command(subcommand)]
        command: handoff::HandoffCommand,
    },
    /// Send, acknowledge or show a local message.
    Msg {
        #[command(subcommand)]
        command: MessageCommand,
    },
    /// Propose an agent from the project’s accounts.
    Route(route::RouteArgs),
    /// Import a lane document from a local fixture.
    Observe {
        #[arg(long)]
        fixture: PathBuf,
    },
    /// Publish activity for a configured local participant.
    Beat(presence::BeatArgs),
    /// Assess a diff and record local gate evidence.
    Gate {
        #[command(subcommand)]
        command: gate::GateCommand,
    },
    /// Plan applier slots and local merge proposals.
    Train {
        #[command(subcommand)]
        command: train::TrainCommand,
    },
    /// Replay a recorded history and show conditions as they change.
    Watch(watchers::WatchArgs),
    /// Render an evidence-backed morning report.
    Report(report::ReportArgs),
    /// View holds or request a confirmed hold change.
    Hold {
        #[command(subcommand)]
        command: hold::HoldCommand,
    },
    /// Show the local session registry.
    Sessions {
        #[arg(long)]
        json: bool,
    },
    /// Check identity in Fleet-owned fixtures.
    Identity {
        #[command(subcommand)]
        command: presence::IdentityCommand,
    },
    /// Serve the local read-only dashboard.
    Web(web::WebArgs),
    /// Read and manage local threads.
    Thread {
        #[command(subcommand)]
        command: mailbox::ThreadCommand,
    },
    /// Read and mark pending messages delivered for a recipient.
    Inbox {
        recipient: LaneId,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        all: bool,
        #[arg(long, default_value_t = 32, value_parser = clap::value_parser!(u16).range(1..=128))]
        limit: u16,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    Read,
    Write,
}

impl Command {
    fn access(&self) -> Access {
        match self {
            Self::Msg { command } => command.access(),
            Self::Sessions { .. }
            | Self::Watch(_)
            | Self::Report(_)
            | Self::Web(_)
            | Self::Export => Access::Read,
            Self::Hosts { command } => command.access(),
            Self::Handoff { command } => command.access(),
            Self::Identity { command } => command.access(),
            Self::Hold { command } => command.access(),
            Self::Gate { command } => command.access(),
            Self::Train { command } => command.access(),
            Self::Thread { command } => command.access(),
            Self::Inbox { .. } | Self::Beat(_) | Self::Observe { .. } | Self::Route(_) => {
                Access::Write
            }
        }
    }
}

fn run(command: Command) -> Result<ExitCode, Box<dyn std::error::Error>> {
    let root = fleet_home()?;
    let access = command.access();
    let now = unix_now()?;
    let output = io::stdout().lock();
    match command {
        Command::Export => {
            let home = fleet_store::private::PrivateDir::open(&root)?;
            fleet_fed::export::emit(&home, now, output).map_err(Into::into)
        }
        Command::Hosts { command } => federation::run(command, &root, now, output),
        Command::Handoff { command } => handoff::run(command, &root, now, output),
        Command::Web(args) => web::run(args, &root, output).map_err(Into::into),
        Command::Sessions { json } => {
            return presence::sessions(&open_store(&root, access)?, now, json, output);
        }
        Command::Thread { command } => {
            mailbox::thread(command, &root, &mut open_store(&root, access)?, now, output)
        }
        Command::Gate { command } => {
            gate::run(command, &root, &mut open_store(&root, access)?, now, output)
        }
        Command::Train { command } => train::run(command, &open_store(&root, access)?, output),
        Command::Watch(args) => watchers::run(args, output),
        Command::Report(args) => report::run(args, &root, now, output),
        Command::Hold { command } => hold::run(command, &root, now, output),
        Command::Identity { command } => presence::identity(command, &root, now, output),
        Command::Route(args) => {
            route::run(args, &root, &mut open_store(&root, access)?, now, output)
        }
        Command::Observe { fixture } => {
            let source = fleet_client::FixtureSource::new(fixture, None);
            let mut store = open_store(&root, access)?;
            let poll = std::num::NonZeroU64::new(30).expect("positive interval");
            let timing = fleet_store::ObservationTiming::for_poll(poll);
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?
                .block_on(fleet_client::observe_once(&source, &mut store, now, timing))?;
            Ok(())
        }
        Command::Beat(args) => presence::beat(args, &root, now, output),
        Command::Msg { command } => {
            mailbox::message(command, &root, &mut open_store(&root, access)?, now, output)
        }
        Command::Inbox {
            recipient,
            json,
            all,
            limit,
        } => mailbox::inbox(
            (&root, &mut open_store(&root, access)?),
            &recipient,
            now,
            json,
            all,
            usize::from(limit),
            output,
        ),
    }?;
    Ok(ExitCode::SUCCESS)
}

fn open_store(root: &std::path::Path, access: Access) -> fleet_store::Result<Store> {
    match access {
        Access::Read => Store::open_read_only(root),
        Access::Write => Store::open(root, StoreSettings::default()),
    }
}

fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next().is_some_and(|arg| arg == "export")
        && (arguments.next().is_some() || std::env::var_os("SSH_ORIGINAL_COMMAND").is_some())
    {
        eprintln!("Fleet export accepts no arguments or SSH commands.");
        return ExitCode::from(2);
    }
    let command = match Cli::try_parse() {
        Ok(cli) => cli.command,
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            return if error.print().is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
        }
        Err(_) => {
            eprintln!("Invalid Fleet arguments. See --help.");
            return ExitCode::from(2);
        }
    };

    match run(command) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Fleet: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_have_local_access_classes() {
        let id = "0123456789abcdef0123456789abcdef";
        let cases = [
            (
                vec!["fleet", "msg", "show", id, "--recipient", "operator"],
                Access::Read,
            ),
            (
                vec!["fleet", "msg", "ack", id, "--by", "operator"],
                Access::Write,
            ),
            (vec!["fleet", "inbox", "operator"], Access::Write),
            (
                vec![
                    "fleet",
                    "beat",
                    "--host",
                    "local",
                    "--lane",
                    "build",
                    "--participant",
                    "runner",
                    "--state",
                    "busy",
                ],
                Access::Write,
            ),
            (
                vec![
                    "fleet", "msg", "send", "--from", "runner", "--to", "operator", "--kind",
                    "notice", "--text", "Sample",
                ],
                Access::Write,
            ),
        ];
        for (args, access) in cases {
            assert_eq!(Cli::try_parse_from(args).unwrap().command.access(), access);
        }
    }
}
