use std::io::{self, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use fleet_fed::collector;

use clap::Subcommand;
use fleet_fed::export::{self, MAX_EXPORT};
use fleet_fed::registry::{Registry, Transport};
use fleet_fed::sign::HostKey;
use fleet_store::private::PrivateDir;
use fleet_types::Label;
use tokio::io::AsyncReadExt;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum HostsCommand {
    /// Create the local signing identity and print its public key.
    InitKey,
    /// Show the configured federation inventory.
    List,
    /// Prepare a signed snapshot for the export account.
    Publish,
    /// Fetch and verify one configured peer's snapshot.
    Pull { peer: Label },
    /// Collect enrolled peers once, or repeat at the given interval.
    Collect {
        #[arg(long, value_parser = clap::value_parser!(u64).range(1..=3600))]
        interval_seconds: Option<u64>,
        #[arg(long, requires = "interval_seconds", value_parser = clap::value_parser!(u64).range(1..))]
        rounds: Option<u64>,
    },
    /// Show the last collected health for every enrolled peer.
    Health,
    /// Show a peer's stored error excerpts.
    Logs { peer: Label },
}

impl HostsCommand {
    pub fn access(&self) -> super::Access {
        match self {
            Self::List | Self::Pull { .. } | Self::Health | Self::Logs { .. } => {
                super::Access::Read
            }
            Self::InitKey | Self::Publish | Self::Collect { .. } => super::Access::Write,
        }
    }
}

pub fn run(command: HostsCommand, root: &Path, now: u64, mut out: impl Write) -> Result<()> {
    if matches!(command, HostsCommand::InitKey) {
        let _ = rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
        let key = HostKey::initialize(&PrivateDir::create(root)?)?;
        return Ok(writeln!(out, "{}", key.public_key())?);
    }
    let home = PrivateDir::open(root)?;
    let registry = Registry::load(&home)?;
    match command {
        HostsCommand::InitKey => unreachable!(),
        HostsCommand::List => {
            serde_json::to_writer(&mut out, &registry)?;
            writeln!(out)?;
        }
        HostsCommand::Publish => {
            let snapshot = export::publish(&home, &registry, now)?;
            writeln!(out, "Published generation {}", snapshot.payload.generation)?;
        }
        HostsCommand::Pull { peer } => {
            let bytes = runtime()?.block_on(pull(&home, &registry.peer(&peer)?.transport))?;
            let verified = export::verify(&bytes, &registry, &peer, fleetd::unix_now()?)?;
            serde_json::to_writer(&mut out, &verified)?;
            writeln!(out)?;
        }
        HostsCommand::Collect {
            interval_seconds,
            rounds,
        } => {
            runtime()?.block_on(collect(
                &home,
                &registry,
                interval_seconds,
                rounds,
                &mut out,
            ))?;
        }
        HostsCommand::Health => {
            serde_json::to_writer(&mut out, &collector::views(&home, &registry, now)?)?;
            writeln!(out)?;
        }
        HostsCommand::Logs { peer } => {
            serde_json::to_writer(&mut out, &collector::logs(&home, registry.peer(&peer)?)?)?;
            writeln!(out)?;
        }
    }
    Ok(())
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

async fn collect(
    home: &PrivateDir,
    registry: &Registry,
    interval_seconds: Option<u64>,
    rounds: Option<u64>,
    mut out: impl Write,
) -> Result<()> {
    let mut interval = interval_seconds.map(|seconds| {
        let mut timer = tokio::time::interval(Duration::from_secs(seconds));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        timer
    });
    let count = rounds.unwrap_or(if interval.is_some() { u64::MAX } else { 1 });
    for _ in 0..count {
        if let Some(interval) = &mut interval {
            interval.tick().await;
        }
        let _lock = home.lock(".collect.lock")?;
        let mut alerts = Vec::new();
        for peer in registry.peers() {
            let bytes = pull(home, &peer.transport).await.ok();
            match collector::record(home, registry, peer, bytes.as_deref(), fleetd::unix_now()?) {
                Ok(Some(update)) => {
                    alerts.extend(fleetd::alerts::changes(
                        update.previous.as_ref(),
                        &update.current,
                    ));
                }
                Ok(None) | Err(fleet_fed::Error::Record) => (),
                Err(error) => return Err(error.into()),
            }
        }
        let hosts = collector::views(home, registry, fleetd::unix_now()?)?;
        serde_json::to_writer(
            &mut out,
            &serde_json::json!({"schema": 1, "hosts": hosts, "alerts": alerts}),
        )?;
        writeln!(out)?;
        out.flush()?;
    }
    Ok(())
}

async fn pull(home: &PrivateDir, transport: &Transport) -> Result<Vec<u8>> {
    let Transport::Ssh { access, jumps } = transport else {
        return Err("private mesh transport is unavailable".into());
    };
    for file in ["ssh_config", "known_hosts"] {
        home.check_file(file)?;
    }
    let known_hosts = home.path().join("known_hosts");
    let known_hosts = known_hosts
        .to_str()
        .filter(|path| {
            path.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte))
        })
        .ok_or("Fleet SSH configuration path has unsupported characters")?;
    let mut command = tokio::process::Command::new("ssh");
    command
        .env_clear()
        .arg("-F")
        .arg(home.path().join("ssh_config"))
        .args([
            "-nT",
            "-oBatchMode=yes",
            "-oConnectTimeout=5",
            "-oStrictHostKeyChecking=yes",
            "-oUpdateHostKeys=no",
            "-oGlobalKnownHostsFile=none",
            "-oIdentitiesOnly=yes",
            "-oIdentityAgent=none",
            "-oForwardAgent=no",
            "-oClearAllForwardings=yes",
            "-oPermitLocalCommand=no",
            "-oControlMaster=no",
            "-oControlPath=none",
            "-oForwardX11=no",
            "-oRemoteCommand=none",
            "-oPasswordAuthentication=no",
            "-oKbdInteractiveAuthentication=no",
            "-oGSSAPIAuthentication=no",
            "-oHostbasedAuthentication=no",
        ])
        .arg(format!("-oUserKnownHostsFile={known_hosts}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for name in ["PATH", "HOME"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if !jumps.is_empty() {
        let hops = jumps
            .iter()
            .map(Label::as_str)
            .collect::<Vec<_>>()
            .join(",");
        command.args(["-J", &hops]);
    }
    command.args(["--", access.as_str()]);
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().ok_or("SSH output unavailable")?;
    let mut bytes = Vec::new();
    let read = async {
        stdout
            .take(MAX_EXPORT as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > MAX_EXPORT {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "peer status exceeds its size limit",
            ));
        }
        if !child.wait().await?.success() {
            return Err(io::Error::other("SSH status request failed"));
        }
        Ok(())
    };
    match tokio::time::timeout(Duration::from_secs(10), read).await {
        Ok(Ok(())) => (),
        Ok(Err(error)) => {
            let _ = child.kill().await;
            return Err(error.into());
        }
        Err(_) => {
            let _ = child.kill().await;
            return Err("SSH status request timed out".into());
        }
    }
    Ok(bytes)
}
