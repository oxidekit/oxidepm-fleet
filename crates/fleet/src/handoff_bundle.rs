use std::io::Write;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use fleet_fed::bundle::{Policy, Request, MAX_BYTES, PUSH_REMINDER};
use fleet_fed::registry::Registry;
use fleet_store::private::PrivateDir;
use fleet_types::{AuditData, AuditKind, Label};

use crate::{open_store, Access};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum BundleCommand {
    /// Create a bundle and its SHA-256 sidecar for an enrolled peer.
    Create {
        #[command(flatten)]
        source: SourceArgs,
        #[arg(long)]
        out: PathBuf,
    },
    /// Check a copied bundle against local receiving policy.
    Verify {
        #[command(flatten)]
        source: SourceArgs,
        #[command(flatten)]
        policy: PolicyArgs,
        file: PathBuf,
    },
}

#[derive(Args)]
pub struct SourceArgs {
    #[arg(long)]
    peer: Label,
    /// Local checkout or bare repository.
    #[arg(long)]
    repo: PathBuf,
    /// Full object ID of the expected base commit.
    #[arg(long)]
    base: String,
    /// Full branch ref, such as refs/heads/work.
    #[arg(long)]
    branch: String,
}

#[derive(Args)]
pub struct PolicyArgs {
    /// Exact email address expected on every new commit.
    #[arg(long)]
    author: String,
    /// Earliest permitted commit date in RFC 3339 format.
    #[arg(long)]
    date_min: String,
    /// Latest permitted commit date in RFC 3339 format.
    #[arg(long)]
    date_max: String,
    #[arg(long, default_value_t = MAX_BYTES)]
    max_bytes: u64,
    #[arg(long)]
    max_lines: u64,
    /// A frozen repository-relative glob. Repeat for multiple rules.
    #[arg(long)]
    frozen: Vec<String>,
}

pub fn run(command: BundleCommand, home: &PrivateDir, now: u64, mut out: impl Write) -> Result<()> {
    let registry = Registry::load(home)?;
    let (source, file, policy) = match &command {
        BundleCommand::Create { source, out } => (source, out.as_path(), None),
        BundleCommand::Verify {
            source,
            policy,
            file,
        } => (source, file.as_path(), Some(policy)),
    };
    registry.peer(&source.peer)?;
    let request = source.request(file);
    let subject = request.name()?;
    let mut store = open_store(home.path(), Access::Write)?;
    let attempt = match policy {
        Some(policy) => policy
            .build()
            .and_then(|policy| request.verify(home, &policy)),
        None => request.create(home),
    };
    let (kind, digest, reason) = match &attempt {
        Ok(receipt) => (
            if policy.is_some() {
                AuditKind::BundleVerified
            } else {
                AuditKind::BundleCreated
            },
            Some(receipt.digest),
            None,
        ),
        Err(failure) => (
            AuditKind::BundleRejected,
            None,
            Some(failure.code().parse()?),
        ),
    };
    store.append_audit(
        now,
        registry.local,
        kind,
        subject,
        AuditData::Bundle {
            peer: source.peer.clone(),
            digest,
            reason,
        },
    )?;
    let receipt = attempt.map_err(|failure| format!("{} ({failure})", failure.code()))?;
    let action = if policy.is_some() {
        "verified, ready for the owner to push"
    } else {
        "created"
    };
    writeln!(out, "{action}")?;
    writeln!(
        out,
        "Head {} | SHA-256 {} | {} bytes",
        receipt.head, receipt.digest, receipt.bytes
    )?;
    if policy.is_some() {
        writeln!(out, "{PUSH_REMINDER}")?;
    }
    Ok(())
}

impl SourceArgs {
    fn request<'a>(&'a self, file: &'a Path) -> Request<'a> {
        Request {
            repo: &self.repo,
            base: &self.base,
            branch: &self.branch,
            file,
        }
    }
}

impl PolicyArgs {
    fn build(&self) -> std::result::Result<Policy, fleet_fed::bundle::Failure> {
        Policy::new(
            self.author.clone(),
            &self.date_min,
            &self.date_max,
            self.max_bytes,
            self.max_lines,
            self.frozen.clone(),
        )
    }
}
