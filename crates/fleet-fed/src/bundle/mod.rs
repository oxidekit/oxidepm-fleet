mod files;
mod git;
mod policy;

use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use fleet_store::private::PrivateDir;
use fleet_types::{AuditHash, Label};

use self::files::{check_header, Transfer};
use self::git::{is_oid, source_dir, Git};
pub use self::policy::Policy;

pub const MAX_BYTES: u64 = 50 * 1024 * 1024;
pub const PUSH_REMINDER: &str = "Fetch remote-tracking refs first, before running git push.";

#[derive(Clone, Copy, Debug, thiserror::Error)]
pub enum Failure {
    #[error("use an absolute or local path to a private .bundle file outside the repository")]
    Input,
    #[error("invalid receiving policy")]
    Policy,
    #[error("a full Git commit ID and a branch under refs/heads/ are required")]
    Reference,
    #[error("could not safely open the local Git repository")]
    Repository,
    #[error("could not use the private bundle workspace")]
    Workspace,
    #[error("could not create a bundle for the requested range")]
    Create,
    #[error("could not publish a new bundle and digest sidecar")]
    Publish,
    #[error("bundle does not match its SHA-256 sidecar, or the sidecar is unavailable")]
    Digest,
    #[error("Git bundle verification failed for the receiver's repository")]
    BundleVerify,
    #[error("bundle must advertise exactly the expected branch")]
    Head,
    #[error("could not import the verified pack into the private workspace")]
    Import,
    #[error("bundle head must be a new descendant of the expected base commit")]
    Base,
    #[error("could not inspect every introduced commit")]
    History,
    #[error("an introduced commit has an unexpected author or committer")]
    Author,
    #[error("an introduced commit has a date outside the allowed window")]
    Date,
    #[error("bundle exceeds the byte or line ceiling, or contains a blob over 2 MiB")]
    Size,
    #[error("could not measure the size of the bundle tip")]
    SizeCheck,
    #[error("an introduced commit changes a frozen path")]
    Frozen,
    #[error("could not inspect every changed path")]
    FrozenCheck,
}

impl Failure {
    pub fn code(self) -> &'static str {
        match self {
            Self::Input => "invalid-input",
            Self::Policy => "invalid-policy",
            Self::Reference => "invalid-reference",
            Self::Repository => "invalid-repository",
            Self::Workspace => "workspace",
            Self::Create => "bundle-create",
            Self::Publish => "bundle-publish",
            Self::Digest => "digest-mismatch",
            Self::BundleVerify => "bundle-verify",
            Self::Head => "unexpected-head",
            Self::Import => "bundle-import",
            Self::Base => "wrong-base",
            Self::History => "history-check",
            Self::Author => "wrong-author",
            Self::Date => "date-outside-window",
            Self::Size => "size-limit",
            Self::SizeCheck => "size-check",
            Self::Frozen => "frozen-path",
            Self::FrozenCheck => "frozen-check",
        }
    }
}

impl From<io::Error> for Failure {
    fn from(_: io::Error) -> Self {
        Self::Workspace
    }
}

pub struct Request<'a> {
    pub repo: &'a Path,
    pub base: &'a str,
    pub branch: &'a str,
    pub file: &'a Path,
}

pub struct Receipt {
    pub digest: AuditHash,
    pub head: String,
    pub bytes: u64,
}

impl Request<'_> {
    pub fn name(&self) -> Result<Label, Failure> {
        self.file
            .file_name()
            .and_then(OsStr::to_str)
            .filter(|name| name.ends_with(".bundle"))
            .and_then(|name| name.parse().ok())
            .ok_or(Failure::Input)
    }

    pub fn create(&self, home: &PrivateDir) -> Result<Receipt, Failure> {
        let (scratch, source, files) = self.prepare(home)?;
        let git = Git::new(scratch.path())?;
        self.check_ref(&git)?;
        git.check_config(&source).map_err(|_| Failure::Repository)?;
        let head = git
            .run(
                &source,
                "rev-parse",
                ["--verify", "--end-of-options", self.branch],
                &[],
            )
            .map_err(|_| Failure::Reference)?;
        let head = parse_oid(&head).ok_or(Failure::Reference)?;
        if self.base.len() != head.len() || !is_commit(&git, &source, self.base) {
            return Err(Failure::Base);
        }
        check_ancestry(&git, &source, self.base, head)?;

        let bundle = scratch.path().join("transfer.bundle");
        let range = format!("{}..{}", self.base, self.branch);
        git.run(
            &source,
            "bundle",
            [
                OsStr::new("create"),
                OsStr::new("--quiet"),
                bundle.as_os_str(),
                OsStr::new(&range),
            ],
            &[],
        )
        .map_err(|_| Failure::Create)?;
        let actual = advertised_head(&git, &source, &bundle, self.branch)?;
        if actual != head {
            return Err(Failure::Head);
        }
        let (bytes, digest) = files.publish(&bundle)?;
        scratch.close()?;
        Ok(Receipt {
            digest,
            head: actual,
            bytes,
        })
    }

    pub fn verify(&self, home: &PrivateDir, policy: &Policy) -> Result<Receipt, Failure> {
        let (scratch, source, files) = self.prepare(home)?;
        let bundle = scratch.path().join("transfer.bundle");
        let (bytes, digest) = files.snapshot(&bundle)?;
        let git = Git::new(scratch.path())?;
        self.check_ref(&git)?;
        let format = if self.base.len() == 40 {
            "sha1"
        } else {
            "sha256"
        };
        check_header(&bundle, format)?;
        let dir = scratch.path().join("verify.git");
        init_scratch(&git, &dir, &source, format)?;
        git.run(
            &dir,
            "bundle",
            [
                OsStr::new("verify"),
                OsStr::new("--quiet"),
                bundle.as_os_str(),
            ],
            &[],
        )
        .map_err(|_| Failure::BundleVerify)?;
        let head = advertised_head(&git, &dir, &bundle, self.branch)?;
        if !is_commit(&git, &dir, self.base) {
            return Err(Failure::Base);
        }

        let output_ref = "refs/verify/received";
        let mapping = format!("{}:{output_ref}", self.branch);
        git.run(
            &dir,
            "fetch",
            [
                OsStr::new("--no-tags"),
                OsStr::new("--no-write-fetch-head"),
                OsStr::new("--no-auto-maintenance"),
                OsStr::new("--"),
                bundle.as_os_str(),
                OsStr::new(&mapping),
            ],
            &[],
        )
        .map_err(|_| Failure::Import)?;
        let tip = git
            .run(&dir, "rev-parse", ["--verify", output_ref], &[])
            .map_err(|_| Failure::Import)?;
        if parse_oid(&tip) != Some(head.as_str()) {
            return Err(Failure::Import);
        }

        check_ancestry(&git, &dir, self.base, &head)?;
        let range = format!("{}..{head}", self.base);
        let log = git
            .run(
                &dir,
                "log",
                [
                    "-z",
                    "--no-show-signature",
                    "--no-use-mailmap",
                    "--encoding=UTF-8",
                    "--format=%H%x00%ae%x00%ce%x00%at%x00%ct",
                    &range,
                    "--",
                ],
                &[],
            )
            .map_err(|_| Failure::History)?;
        let ids = policy.check_commits(&log)?;
        if bytes > policy.max_bytes {
            return Err(Failure::Size);
        }
        policy.check_size(&git, &dir, &head)?;
        policy.check_frozen(&git, &dir, &ids)?;
        scratch.close()?;
        Ok(Receipt {
            digest,
            head,
            bytes,
        })
    }

    fn prepare(
        &self,
        home: &PrivateDir,
    ) -> Result<(tempfile::TempDir, PathBuf, Transfer), Failure> {
        let source = source_dir(self.repo).map_err(|_| Failure::Repository)?;
        let transfer = Transfer::open(self.file, &source, self.name()?)?;
        let scratch = tempfile::Builder::new()
            .prefix(".bundle-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(home.path())?;
        Ok((scratch, source, transfer))
    }

    fn check_ref(&self, git: &Git<'_>) -> Result<(), Failure> {
        if !is_oid(self.base) || self.branch.len() > 256 || !self.branch.starts_with("refs/heads/")
        {
            return Err(Failure::Reference);
        }
        git.run(
            Path::new("/dev/null"),
            "check-ref-format",
            [self.branch],
            &[],
        )
        .map_err(|_| Failure::Reference)?;
        Ok(())
    }
}

fn init_scratch(git: &Git<'_>, dir: &Path, source: &Path, format: &str) -> Result<(), Failure> {
    let format = format!("--object-format={format}");
    git.run(
        dir,
        "init",
        [
            OsStr::new("--bare"),
            OsStr::new("--quiet"),
            OsStr::new("--template="),
            OsStr::new(&format),
        ],
        &[],
    )?;

    let mut objects = source.join("objects").into_os_string().into_encoded_bytes();
    if objects.contains(&b'\n') || objects.contains(&b'\r') {
        return Err(Failure::Repository);
    }
    objects.push(b'\n');
    fs::write(dir.join("objects/info/alternates"), objects)?;
    Ok(())
}

fn advertised_head(
    git: &Git<'_>,
    dir: &Path,
    bundle: &Path,
    branch: &str,
) -> Result<String, Failure> {
    let heads = git
        .run(
            dir,
            "bundle",
            [OsStr::new("list-heads"), bundle.as_os_str()],
            &[],
        )
        .map_err(|_| Failure::Head)?;
    let (oid, name) = std::str::from_utf8(&heads)
        .ok()
        .and_then(|line| line.strip_suffix('\n'))
        .and_then(|line| line.split_once(' '))
        .ok_or(Failure::Head)?;
    if !is_oid(oid) || name != branch {
        return Err(Failure::Head);
    }
    Ok(oid.into())
}

fn parse_oid(output: &[u8]) -> Option<&str> {
    std::str::from_utf8(output)
        .ok()?
        .strip_suffix('\n')
        .filter(|oid| is_oid(oid))
}

fn check_ancestry(git: &Git<'_>, dir: &Path, base: &str, head: &str) -> Result<(), Failure> {
    if base == head || !is_commit(git, dir, head) {
        return Err(Failure::Base);
    }
    git.run(dir, "merge-base", ["--is-ancestor", base, head], &[])
        .map_err(|_| Failure::Base)?;
    Ok(())
}

fn is_commit(git: &Git<'_>, dir: &Path, id: &str) -> bool {
    git.run(dir, "cat-file", ["-t", id], &[])
        .is_ok_and(|kind| kind == b"commit\n")
}
