use std::fs::File;
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use fleet_fed::handoff::{self, Policy, SignedOffer, MAX_LIFETIME, MAX_OFFER};
use fleet_fed::{registry::Registry, sign::HostKey};
use fleet_store::{private::PrivateDir, HandoffChange, HandoffState, StoredHandoff};
use fleet_types::{Bounded, HandoffRight, HandoffScope, Label, MessageId, ScopePath};
use fleetd::approvals::ApprovalInbox;
use rustix::fs::{open, Mode, OFlags};

use crate::{open_store, Access};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum HandoffCommand {
    /// Create or verify a local Git bundle for a hand-off.
    #[command(subcommand)]
    Bundle(crate::handoff_bundle::BundleCommand),
    /// Sign an offer for an enrolled peer.
    Offer(OfferArgs),
    /// Recover an offer from the local outbox.
    Outbox { nonce: MessageId },
    /// Import a verified offer to the configured local inbox.
    Receive { file: PathBuf },
    /// Request a decision in the local OxidePM approval inbox.
    Request { nonce: MessageId },
    /// Confirm and claim one approved offer from a terminal.
    Accept { nonce: MessageId },
    /// Show a current grant.
    Grant { nonce: MessageId },
    /// Revoke a received offer or grant from a terminal.
    Revoke { nonce: MessageId },
}

impl HandoffCommand {
    pub fn access(&self) -> Access {
        match self {
            Self::Grant { .. } | Self::Outbox { .. } => Access::Read,
            _ => Access::Write,
        }
    }
}

#[derive(Args)]
pub struct OfferArgs {
    task: Label,
    #[arg(long)]
    to: Label,
    #[arg(long = "right", required = true, value_parser = right)]
    rights: Vec<HandoffRight>,
    #[arg(long = "path", value_parser = scope_path)]
    paths: Vec<ScopePath>,
    #[arg(long = "branch", value_parser = scope_path)]
    branches: Vec<ScopePath>,
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=MAX_LIFETIME))]
    expires_in: u64,
}

fn right(value: &str) -> std::result::Result<HandoffRight, &'static str> {
    match value {
        "read-status" => Ok(HandoffRight::ReadStatus),
        "deliver-message" => Ok(HandoffRight::DeliverMessage),
        "work-in-own-branch" => Ok(HandoffRight::WorkInOwnBranch),
        _ => Err("invalid hand-off right"),
    }
}

fn scope_path(value: &str) -> fleet_types::ValidationResult<ScopePath> {
    ScopePath::try_from(value.to_owned())
}

pub fn run(command: HandoffCommand, root: &Path, now: u64, mut out: impl Write) -> Result<()> {
    let home = PrivateDir::open(root)?;
    match command {
        HandoffCommand::Bundle(command) => crate::handoff_bundle::run(command, &home, now, out)?,
        HandoffCommand::Offer(args) => {
            let registry = Registry::load(&home)?;
            let scope = HandoffScope {
                paths: Bounded::new(args.paths)?,
                branches: Bounded::new(args.branches)?,
            };
            let expires = now
                .checked_add(args.expires_in)
                .ok_or("invalid hand-off expiry")?;
            let envelope = handoff::issue(
                &registry,
                &HostKey::load(&home)?,
                args.task,
                args.to.clone(),
                scope,
                Bounded::new(args.rights)?,
                (now, expires),
            )?;
            let record = handoff::record(&envelope, args.to)?;
            let _lock = home.lock(".handoff.lock")?;
            open_store(root, Access::Write)?.record_handoff_offer(&record, now)?;
            out.write_all(&record.envelope)?;
        }
        HandoffCommand::Outbox { nonce } => {
            let row = open_store(root, Access::Read)?.handoff(nonce)?;
            require(&row, HandoffState::Offered)?;
            if now < row.updated_at || now >= row.record.expires_at {
                return Err("hand-off is outside its validity window".into());
            }
            out.write_all(&row.record.envelope)?;
        }
        HandoffCommand::Receive { file } => {
            let bytes = read_offer(&file)?;
            let _lock = home.lock(".handoff.lock")?;
            let now = fleetd::unix_now()?;
            let registry = Registry::load(&home)?;
            let policy = Policy::load(&home)?;
            let signed = handoff::verify(&bytes, &registry, &policy, now)?;
            let record = handoff::record(&signed, signed.payload.handoff.from_host.clone())?;
            let mut store = open_store(root, Access::Write)?;
            store.receive_handoff(
                &record,
                policy.inbox.clone(),
                now,
                fleetd::mailbox::limits(root)?,
            )?;
            crate::mailbox::refresh_inbox(root, &store, &policy.inbox);
            writeln!(out, "{}", record.nonce)?;
        }
        HandoffCommand::Request { nonce } => {
            let _lock = home.lock(".handoff.lock")?;
            let mut store = open_store(root, Access::Write)?;
            let row = store.handoff(nonce)?;
            let signed = current(&home, &row, now)?;
            if row.state == HandoffState::Requested {
                describe(&row, &signed, &mut out)?;
                writeln!(out, "Approval {}", approval_id(&row)?)?;
                return Ok(());
            }
            require(&row, HandoffState::Received)?;
            let id = inbox()?.request(&row.record, &signed.payload.handoff)?;
            store.change_handoff(nonce, fleetd::unix_now()?, HandoffChange::Request(&id))?;
            describe(&row, &signed, &mut out)?;
            writeln!(out, "Approval {id}")?;
        }
        HandoffCommand::Accept { nonce } => {
            let row = open_store(root, Access::Read)?.handoff(nonce)?;
            require(&row, HandoffState::Requested)?;
            let signed = current(&home, &row, now)?;
            describe(&row, &signed, &mut out)?;
            confirm("accept", &mut out)?;

            let _lock = home.lock(".handoff.lock")?;
            let mut store = open_store(root, Access::Write)?;
            let row = store.handoff(nonce)?;
            require(&row, HandoffState::Requested)?;
            let signed = current(&home, &row, fleetd::unix_now()?)?;
            inbox()?.claim(&row.record, &signed.payload.handoff, approval_id(&row)?)?;
            store.change_handoff(nonce, fleetd::unix_now()?, HandoffChange::Grant)?;
            writeln!(out, "{nonce} granted")?;
        }
        HandoffCommand::Grant { nonce } => {
            let row = open_store(root, Access::Read)?.handoff(nonce)?;
            require(&row, HandoffState::Granted)?;
            let signed = current(&home, &row, now)?;
            serde_json::to_writer(&mut out, &signed.payload.handoff)?;
            writeln!(out)?;
        }
        HandoffCommand::Revoke { nonce } => {
            let row = open_store(root, Access::Read)?.handoff(nonce)?;
            writeln!(out, "Revoke hand-off {nonce} from {}?", row.record.peer)?;
            confirm("revoke", &mut out)?;

            let _lock = home.lock(".handoff.lock")?;
            open_store(root, Access::Write)?.change_handoff(
                nonce,
                fleetd::unix_now()?,
                HandoffChange::Revoke,
            )?;
            writeln!(out, "{nonce} revoked")?;
        }
    }
    Ok(())
}

fn current(home: &PrivateDir, row: &StoredHandoff, now: u64) -> Result<SignedOffer> {
    if now < row.updated_at {
        return Err("hand-off clock moved backward".into());
    }
    let registry = Registry::load(home)?;
    let policy = Policy::load(home)?;
    let signed = handoff::verify(&row.record.envelope, &registry, &policy, now)?;
    let offer = &signed.payload.handoff;
    let check = handoff::record(&signed, offer.from_host.clone())?;
    if check.nonce != row.record.nonce
        || check.peer != row.record.peer
        || check.expires_at != row.record.expires_at
        || check.digest != row.record.digest
    {
        return Err("stored hand-off does not match the verified offer".into());
    }
    Ok(signed)
}

fn require(row: &StoredHandoff, state: HandoffState) -> Result<()> {
    if row.state != state {
        return Err(fleet_store::StoreError::HandoffUnavailable.into());
    }
    Ok(())
}

fn inbox() -> Result<ApprovalInbox> {
    let home = std::env::var_os("OXIDEPM_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".oxidepm")))
        .filter(|path| path.is_absolute())
        .ok_or("OxidePM home is unavailable")?;
    Ok(ApprovalInbox::open(&home)?)
}

fn approval_id(row: &StoredHandoff) -> Result<&str> {
    row.approval_id
        .as_deref()
        .ok_or_else(|| "the hand-off has no bound approval request".into())
}

fn describe(row: &StoredHandoff, signed: &SignedOffer, out: &mut impl Write) -> Result<()> {
    writeln!(out, "Offer digest {}", row.record.digest)?;
    serde_json::to_writer_pretty(&mut *out, &signed.payload.handoff)?;
    writeln!(out)?;
    Ok(())
}

fn confirm(word: &str, out: &mut impl Write) -> Result<()> {
    let stdin = io::stdin();
    if !stdin.is_terminal() || !io::stdout().is_terminal() {
        return Err("hand-off decisions require an interactive terminal".into());
    }
    writeln!(out, "Type {word} to confirm.")?;
    out.flush()?;
    let mut input = stdin.lock();
    let answer = format!("{word}\n");
    if !input.fill_buf()?.starts_with(answer.as_bytes()) {
        return Err("hand-off decision cancelled".into());
    }
    input.consume(answer.len());
    Ok(())
}

fn read_offer(path: &Path) -> Result<Vec<u8>> {
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err("hand-off input must be a regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_OFFER as u64 + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}
