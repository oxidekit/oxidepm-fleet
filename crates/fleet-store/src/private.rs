use std::ffi::OsStr;
use std::fs::{DirBuilder, File};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::{flock, open, openat, statat, AtFlags, FileType, FlockOperation, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::geteuid;

const LOCK_WAIT: Duration = Duration::from_secs(5);

pub struct PrivateDir {
    path: PathBuf,
    handle: File,
}

impl PrivateDir {
    pub fn open(path: &Path) -> io::Result<Self> {
        let handle = File::from(open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let metadata = handle.metadata()?;
        if metadata.uid() != geteuid().as_raw() || metadata.mode() & 0o7777 != 0o700 {
            return Err(unsafe_permissions());
        }
        // SQLite accepts paths. Check that the path still names the opened directory.
        let path = path.canonicalize()?;
        check_ancestors(&path)?;
        let current = path.metadata()?;
        if (metadata.dev(), metadata.ino()) != (current.dev(), current.ino()) {
            return Err(unsafe_permissions());
        }
        Ok(Self { path, handle })
    }

    pub fn create(path: &Path) -> io::Result<Self> {
        if !path.exists() {
            DirBuilder::new().recursive(true).mode(0o700).create(path)?;
        }
        Self::open(path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn open_file(&self, name: &str) -> io::Result<File> {
        self.file(name, OFlags::RDONLY, Mode::empty())
    }

    pub fn create_file(&self, name: &str) -> io::Result<File> {
        match self.create_new_file(name) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                self.file(name, OFlags::RDWR, Mode::empty())
            }
            result => result,
        }
    }

    pub(crate) fn create_new_file(&self, name: &str) -> io::Result<File> {
        self.file(
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL,
            Mode::RUSR | Mode::WUSR,
        )
    }

    // Closing a fresh descriptor for a live SQLite file can release process-owned locks.
    pub fn check_file(&self, name: &str) -> io::Result<()> {
        check_name(name)?;
        let metadata = statat(&self.handle, name, AtFlags::SYMLINK_NOFOLLOW)?;
        check_private_file(
            FileType::from_raw_mode(metadata.st_mode) == FileType::RegularFile
                && metadata.st_nlink == 1,
            metadata.st_uid,
            metadata.st_mode,
        )
    }

    fn file(&self, name: &str, flags: OFlags, mode: Mode) -> io::Result<File> {
        check_name(name)?;
        let file = File::from(openat(
            &self.handle,
            name,
            flags | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            mode,
        )?);
        let metadata = file.metadata()?;
        check_private_file(
            metadata.is_file() && metadata.nlink() == 1,
            metadata.uid(),
            metadata.mode(),
        )?;
        Ok(file)
    }

    pub fn replace(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        match self.check_file(name) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let mut temporary = tempfile::Builder::new()
            .prefix(".fleet-")
            .permissions(std::fs::Permissions::from_mode(0o600))
            .tempfile_in(&self.path)?;
        temporary
            .as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
        temporary.write_all(bytes)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(self.path.join(name))
            .map_err(|error| error.error)?;
        self.handle.sync_all()
    }

    pub fn lock(&self, name: &str) -> io::Result<File> {
        let handle = self.create_file(name)?;
        let started = Instant::now();
        loop {
            match flock(&handle, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(handle),
                Err(Errno::WOULDBLOCK) if started.elapsed() < LOCK_WAIT => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(Errno::WOULDBLOCK) => return Err(io::ErrorKind::TimedOut.into()),
                Err(error) => return Err(error.into()),
            }
        }
    }
}

fn check_name(name: &str) -> io::Result<()> {
    if Path::new(name).file_name() != Some(OsStr::new(name)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid private filename",
        ));
    }
    Ok(())
}

fn check_private_file(unique_regular_file: bool, uid: u32, mode: u32) -> io::Result<()> {
    if !unique_regular_file || uid != geteuid().as_raw() || mode & 0o7777 != 0o600 {
        return Err(unsafe_permissions());
    }
    Ok(())
}

fn check_ancestors(path: &Path) -> io::Result<()> {
    let effective_uid = geteuid().as_raw();
    for ancestor in path.ancestors().skip(1) {
        let metadata = ancestor.metadata()?;
        let owned_by_user_or_root = metadata.uid() == 0 || metadata.uid() == effective_uid;
        let safely_writable = metadata.mode() & 0o022 == 0 || metadata.mode() & 0o1000 != 0;
        if !metadata.is_dir() || !owned_by_user_or_root || !safely_writable {
            return Err(unsafe_permissions());
        }
    }
    Ok(())
}

fn unsafe_permissions() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unsafe Fleet state ownership, mode, or file type",
    )
}
