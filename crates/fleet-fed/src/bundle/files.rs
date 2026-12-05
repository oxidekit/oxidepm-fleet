use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use fleet_store::private::PrivateDir;
use fleet_types::{AuditHash, Label};
use sha2::{Digest, Sha256};

use super::{Failure, MAX_BYTES};

pub(super) struct Transfer {
    dir: PrivateDir,
    name: Label,
    sidecar: String,
}

impl Transfer {
    pub(super) fn open(path: &Path, source: &Path, name: Label) -> Result<Self, Failure> {
        let parent = path.parent().filter(|path| !path.as_os_str().is_empty());
        let dir = PrivateDir::open(parent.unwrap_or(Path::new(".")))?;
        let root = path_root(source);
        if dir.path().starts_with(root) {
            return Err(Failure::Input);
        }
        let sidecar = format!("{name}.sha256");
        Ok(Self { dir, name, sidecar })
    }

    pub(super) fn publish(&self, path: &Path) -> Result<(u64, AuditHash), Failure> {
        let mut bundle = self.staged()?;
        let mut sidecar = self.staged()?;
        let (bytes, digest) = copy_hashed(File::open(path)?, bundle.as_file_mut())?;
        writeln!(sidecar, "{digest}  {}", self.name)?;
        bundle.as_file().sync_all()?;
        sidecar.as_file().sync_all()?;

        bundle
            .persist_noclobber(self.dir.path().join(self.name.as_str()))
            .map_err(|_| Failure::Publish)?;
        if sidecar
            .persist_noclobber(self.dir.path().join(&self.sidecar))
            .is_err()
        {
            let _ = fs::remove_file(self.dir.path().join(self.name.as_str()));
            return Err(Failure::Publish);
        }
        Ok((bytes, digest))
    }

    pub(super) fn snapshot(&self, path: &Path) -> Result<(u64, AuditHash), Failure> {
        let digest_line = self
            .dir
            .open_file(&self.sidecar)
            .map_err(|_| Failure::Digest)?;
        let mut expected = String::new();
        digest_line
            .take(256)
            .read_to_string(&mut expected)
            .map_err(|_| Failure::Digest)?;
        let suffix = format!("  {}\n", self.name);
        let expected: AuditHash = expected
            .strip_suffix(&suffix)
            .ok_or(Failure::Digest)?
            .to_ascii_lowercase()
            .parse()
            .map_err(|_| Failure::Digest)?;
        let bundle = self
            .dir
            .open_file(self.name.as_str())
            .map_err(|_| Failure::Input)?;
        let (bytes, actual) = copy_hashed(bundle, &mut File::create_new(path)?)?;
        if actual != expected {
            return Err(Failure::Digest);
        }
        Ok((bytes, actual))
    }

    fn staged(&self) -> io::Result<tempfile::NamedTempFile> {
        tempfile::Builder::new()
            .prefix(".bundle-")
            .permissions(fs::Permissions::from_mode(0o600))
            .tempfile_in(self.dir.path())
    }
}

fn path_root(source: &Path) -> &Path {
    if source.file_name().is_some_and(|name| name == ".git") {
        source.parent().expect("canonical repository directory")
    } else {
        source
    }
}

fn copy_hashed(mut from: File, to: &mut File) -> Result<(u64, AuditHash), Failure> {
    if from.metadata()?.len() > MAX_BYTES {
        return Err(Failure::Size);
    }
    let mut digest = Sha256::new();
    let mut bytes = 0;
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        bytes += read as u64;
        if bytes > MAX_BYTES {
            return Err(Failure::Size);
        }
        digest.update(&buffer[..read]);
        to.write_all(&buffer[..read])?;
    }
    Ok((bytes, AuditHash::new(digest.finalize().into())))
}

pub(super) fn check_header(path: &Path, format: &str) -> Result<(), Failure> {
    let parse = || -> io::Result<bool> {
        let mut reader = BufReader::new(File::open(path)?).take(256 * 1024);
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line)?;
        if !matches!(line.as_slice(), b"# v2 git bundle\n" | b"# v3 git bundle\n") {
            return Ok(false);
        }
        let capability = format!("@object-format={format}\n");
        loop {
            line.clear();
            reader.read_until(b'\n', &mut line)?;
            if line == b"\n" {
                return Ok(true);
            }
            if !line.ends_with(b"\n") || (line.starts_with(b"@") && line != capability.as_bytes()) {
                return Ok(false);
            }
        }
    };
    match parse() {
        Ok(true) => Ok(()),
        _ => Err(Failure::BundleVerify),
    }
}
