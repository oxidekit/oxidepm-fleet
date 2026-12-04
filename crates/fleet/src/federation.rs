use std::io::{self, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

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
}

impl HostsCommand {
    pub fn access(&self) -> super::Access {
        match self {
            Self::List | Self::Pull { .. } => super::Access::Read,
            Self::InitKey | Self::Publish => super::Access::Write,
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
            let bytes = pull(&home, &registry.peer(&peer)?.transport)?;
            let verified = export::verify(&bytes, &registry, &peer, fleetd::unix_now()?)?;
            serde_json::to_writer(&mut out, &verified)?;
            writeln!(out)?;
        }
    }
    Ok(())
}

fn pull(home: &PrivateDir, transport: &Transport) -> Result<Vec<u8>> {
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
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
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
        })
}
