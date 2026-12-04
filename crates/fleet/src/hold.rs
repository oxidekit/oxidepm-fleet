use std::io::{self, BufRead, IsTerminal, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use clap::Subcommand;
use fleet_store::{ObservationTiming, Store, StoreSettings};
use fleet_types::{HoldFeed, HoldOrigin, HoldRecord, Text};
use fleetd::holds::{clean_reason, core_holds, guard_holds, target, timestamp, HoldTarget};
use tokio::{io::AsyncReadExt, process::Command};

const MAX_OUTPUT: usize = 16 * 1024;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum HoldCommand {
    /// Park future launches of an app or add a Guard tag rule.
    Set {
        target: String,
        #[arg(long)]
        reason: String,
        #[arg(long = "for", conflicts_with = "tag")]
        duration: Option<String>,
        #[arg(long, requires = "tag")]
        until: Option<String>,
        #[arg(long, requires = "until")]
        tag: bool,
    },
    /// Release an app hold or lift a Guard tag rule.
    Lift {
        target: String,
        #[arg(long)]
        tag: bool,
    },
    /// Show cached holds and optionally refresh Guard's tag list.
    List {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        refresh_guard: bool,
    },
    /// Import process hold observations from a local fixture.
    Observe {
        #[arg(long)]
        fixture: PathBuf,
    },
}

impl HoldCommand {
    pub fn access(&self) -> super::Access {
        match self {
            Self::List {
                refresh_guard: false,
                ..
            } => super::Access::Read,
            _ => super::Access::Write,
        }
    }
}

enum Expiry {
    Relative(u64),
    Absolute(u64),
    Indefinite,
}

fn parse_duration(value: &str) -> Result<u64> {
    let input = value.trim().to_ascii_lowercase();
    let mut remaining = input.as_str();
    let mut total = 0u64;
    let bad = "hold duration must be a positive time in seconds, minutes, hours, or days";
    while !remaining.is_empty() {
        let end = remaining
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(remaining.len());
        let (digits, suffix) = remaining.split_at(end);
        let amount: u64 = digits.parse().map_err(|_| bad)?;
        let unit = match suffix.as_bytes().first() {
            None | Some(b's') => 1,
            Some(b'm') => 60,
            Some(b'h') => 3600,
            Some(b'd') => 86400,
            _ => return Err(bad.into()),
        };
        total = amount
            .checked_mul(unit)
            .and_then(|seconds| total.checked_add(seconds))
            .ok_or(bad)?;
        remaining = suffix.get(1..).unwrap_or_default();
    }
    if total == 0 || i64::try_from(total).is_err() {
        return Err(bad.into());
    }
    Ok(total)
}

pub fn run(command: HoldCommand, root: &Path, now: u64, mut out: impl Write) -> Result<()> {
    let open = || Store::open(root, StoreSettings::default());
    match command {
        HoldCommand::Observe { fixture } => {
            let content = fleet_client::read_fixture(&fixture)?;
            let mut store = open()?;
            let rows = core_holds(&content, &store.observations(now, timing())?, now)?;
            store.sync_holds(HoldFeed::Core, rows, now)?;
        }
        HoldCommand::List {
            json,
            refresh_guard,
        } => {
            let store = if refresh_guard {
                let mut store = open()?;
                let reply = host(&["guard", "hold", "list", "--json"])?;
                store.sync_holds(HoldFeed::Guard, guard_holds(&reply, now)?, now)?;
                store
            } else {
                Store::open_read_only(root)?
            };
            let panel = store.holds(now)?;
            if json {
                serde_json::to_writer(&mut out, &panel)?;
                writeln!(out)?;
            } else {
                for row in panel.rows {
                    writeln!(
                        out,
                        "{} {} (until {}, source {:?}, age {}s)",
                        row.hold.target.as_str(),
                        row.waiting,
                        row.hold
                            .until
                            .map_or_else(|| "indefinite".into(), |at| at.to_string()),
                        row.hold.source,
                        row.age_secs
                    )?;
                }
                for source in panel.stale_sources {
                    writeln!(out, "{} observations unavailable or stale", source.name())?;
                }
            }
        }
        HoldCommand::Set {
            target,
            reason,
            duration,
            until,
            tag,
        } => {
            let reason = clean_reason(&reason)?;
            if !tag && reason.as_str().starts_with('-') {
                return Err("hold reason must start with text".into());
            }
            let expiry = match (until.as_deref(), duration.as_deref()) {
                (Some(at), _) => Expiry::Absolute(timestamp(at)?),
                (_, Some(value)) => Expiry::Relative(parse_duration(value)?),
                _ => Expiry::Indefinite,
            };
            let mut argv = if tag {
                vec![
                    "guard",
                    "hold",
                    "add",
                    target.as_str(),
                    "--reason",
                    reason.as_str(),
                    "--until",
                    until.as_deref().ok_or("Guard hold expiry is required")?,
                ]
            } else {
                vec!["hold", target.as_str(), "--reason", reason.as_str()]
            };
            if let Some(value) = duration.as_deref() {
                argv.extend(["--for", value]);
            }
            apply(
                root,
                &target,
                tag,
                Some((reason.clone(), expiry)),
                &argv,
                &mut out,
            )?;
        }
        HoldCommand::Lift { target, tag } => {
            let argv = if tag {
                vec!["guard", "hold", "lift", &target]
            } else {
                vec!["release", &target]
            };
            apply(root, &target, tag, None, &argv, &mut out)?;
        }
    }
    Ok(())
}

fn timing() -> ObservationTiming {
    ObservationTiming::for_poll(NonZeroU64::new(30).expect("positive interval"))
}

fn apply(
    root: &Path,
    selector: &str,
    guard: bool,
    set: Option<(Text<256>, Expiry)>,
    argv: &[&str],
    out: &mut impl Write,
) -> Result<()> {
    target(selector, guard, &[])?;
    confirm(argv, out)?;
    let now = fleetd::unix_now()?;
    let mut store = Store::open(root, StoreSettings::default())?;
    let HoldTarget {
        target,
        project,
        account,
    } = target(selector, guard, &store.observations(now, timing())?)?;
    let lift = set.is_none();
    let (reason, expiry) = set.unwrap_or((Text::new("released")?, Expiry::Indefinite));
    let until = match expiry {
        Expiry::Absolute(at) if at <= now => return Err("hold expiry must be in the future".into()),
        Expiry::Absolute(at) => Some(at),
        Expiry::Relative(seconds) => Some(
            now.checked_add(seconds)
                .filter(|at| i64::try_from(*at).is_ok())
                .ok_or("hold duration is out of range")?,
        ),
        Expiry::Indefinite => None,
    };
    let response = host(argv)?;
    let feed = if guard {
        HoldFeed::Guard
    } else {
        HoldFeed::Core
    };
    let source = if guard {
        HoldOrigin::Guard
    } else {
        HoldOrigin::Operator
    };
    let hold = HoldRecord {
        target,
        project,
        account,
        reason,
        until,
        source,
        set_at: Some(now),
    };
    if store.record_hold_action(feed, hold, lift, now).is_err() {
        return Err("host command succeeded; Fleet could not record the hold change".into());
    }
    let output = display(&response);
    if !output.is_empty() {
        writeln!(out, "{output}")?;
    }
    Ok(())
}

fn confirm(argv: &[&str], out: &mut impl Write) -> Result<()> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Err("hold changes require an interactive terminal".into());
    }
    writeln!(out, "Run oxidepm {argv:?}? Type yes to continue.")?;
    out.flush()?;
    let mut input = stdin.lock();
    let bytes = input.fill_buf()?;
    if !bytes.starts_with(b"yes\n") {
        return Err("hold change cancelled".into());
    }
    input.consume(4);
    Ok(())
}

fn display(bytes: &[u8]) -> String {
    Text::<MAX_OUTPUT>::from_terminal_input(String::from_utf8_lossy(bytes))
        .map(|text| text.as_str().trim().to_owned())
        .unwrap_or_default()
}

fn host(argv: &[&str]) -> Result<Vec<u8>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(10), invoke(argv))
                .await
                .map_err(|_| "host command timed out")?
        })
}

async fn invoke(argv: &[&str]) -> Result<Vec<u8>> {
    let mut command = Command::new("oxidepm");
    command
        .args(argv)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in ["PATH", "HOME", "OXIDEPM_HOME"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().ok_or("host output unavailable")?;
    let stderr = child.stderr.take().ok_or("host error output unavailable")?;
    let (stdout, stderr) = tokio::try_join!(read_bounded(stdout), read_bounded(stderr))?;
    if !child.wait().await?.success() {
        let diagnostic = display(if stderr.is_empty() { &stdout } else { &stderr });
        return Err(if diagnostic.is_empty() {
            "host command failed".into()
        } else {
            diagnostic.into()
        });
    }
    Ok(stdout)
}

async fn read_bounded(stream: impl tokio::io::AsyncRead + Unpin) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream
        .take(MAX_OUTPUT as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MAX_OUTPUT {
        return Err("host command output exceeds its size limit".into());
    }
    Ok(bytes)
}
