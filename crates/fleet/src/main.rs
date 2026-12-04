include!("../../../platform.rs");

mod mailbox;
mod presence;
mod route;

use std::env;
use std::io;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{error::ErrorKind, Parser, Subcommand};
use fleet_store::{Store, StoreSettings};
use fleet_types::Label;

use mailbox::MessageCommand;

#[derive(Parser)]
#[command(version, about = "Local OxidePM Fleet tools")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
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
    /// Read and mark pending messages delivered for a recipient.
    Inbox {
        recipient: Label,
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
            Self::Inbox { .. } | Self::Beat(_) | Self::Observe { .. } | Self::Route(_) => {
                Access::Write
            }
        }
    }
}

fn fleet_home() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("FLEET_HOME") {
        if path.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Fleet home is empty",
            ));
        }
        return Ok(PathBuf::from(path));
    }
    if let Some(path) = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok(path.join("oxidepm-fleet"));
    }
    env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path).join(".local/share/oxidepm-fleet"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Fleet home is unavailable"))
}

fn run(command: Command) -> Result<(), Box<dyn std::error::Error>> {
    let root = fleet_home()?;
    let access = command.access();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let output = io::stdout().lock();
    match command {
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
            mailbox::message(command, &mut open_store(&root, access)?, now, output)
        }
        Command::Inbox {
            recipient,
            json,
            all,
            limit,
        } => mailbox::inbox(
            &mut open_store(&root, access)?,
            &recipient,
            now,
            json,
            all,
            usize::from(limit),
            output,
        ),
    }
}

fn open_store(root: &std::path::Path, access: Access) -> fleet_store::Result<Store> {
    match access {
        Access::Read => Store::open_read_only(root),
        Access::Write => Store::open(root, StoreSettings::default()),
    }
}

fn main() -> ExitCode {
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

    if let Err(error) = run(command) {
        eprintln!("Fleet: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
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
