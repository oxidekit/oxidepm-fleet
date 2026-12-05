use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::{fcntl_getfl, fcntl_setfl, OFlags};
use rustix::process::{geteuid, kill_process_group, waitid, Pid, Signal, WaitId, WaitIdOptions};

pub(super) const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
const SESSION_TIMEOUT: Duration = Duration::from_secs(90);

pub(super) struct Git<'a> {
    program: &'static Path,
    root: &'a Path,
    deadline: Instant,
}

impl<'a> Git<'a> {
    pub(super) fn new(root: &'a Path) -> io::Result<Self> {
        let uid = geteuid().as_raw();
        let program = ["/usr/bin/git", "/usr/local/bin/git"]
            .into_iter()
            .map(Path::new)
            .find(|path| {
                fs::symlink_metadata(path).is_ok_and(|metadata| {
                    metadata.is_file()
                        && metadata.mode() & 0o111 != 0
                        && ((metadata.uid() == 0 && metadata.mode() & 0o022 == 0)
                            || (metadata.uid() == uid && metadata.mode() & 0o222 == 0))
                })
            })
            .ok_or_else(|| io::Error::other("trusted Git executable unavailable"))?;
        Ok(Self {
            program,
            root,
            deadline: Instant::now() + SESSION_TIMEOUT,
        })
    }

    pub(super) fn run(
        &self,
        dir: &Path,
        command: &str,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        input: &[u8],
    ) -> io::Result<Vec<u8>> {
        let mut child = Command::new(self.program);
        child
            .current_dir(self.root)
            .env_clear()
            .env("HOME", self.root)
            .env("LANG", "C")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .args([
                "--no-pager",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.attributesFile=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "core.commitGraph=false",
                "-c",
                "core.multiPackIndex=false",
                // The scratch repository borrows objects, never the alternate's refs.
                "-c",
                "core.alternateRefsCommand=/usr/bin/true",
                "-c",
                "protocol.allow=never",
                "-c",
                "protocol.file.allow=user",
                "-c",
                "fetch.fsckObjects=true",
                "-c",
                "pack.threads=1",
            ]);
        child.arg("--git-dir").arg(dir).arg(command).args(args);
        let deadline = self.deadline.min(Instant::now() + COMMAND_TIMEOUT);
        run(child, input, deadline)
    }

    // Only the producing repository supplies Git configuration. Read its local file
    // without includes before using it. The receiver supplies only base objects.
    pub(super) fn check_config(&self, source: &Path) -> io::Result<()> {
        let config = source.join("config");
        if !fs::symlink_metadata(&config)?.is_file() {
            return Err(io::Error::other("expected a regular Git config file"));
        }
        let settings = self.run(
            Path::new("/dev/null"),
            "config",
            [
                OsStr::new("--file"),
                config.as_os_str(),
                OsStr::new("--no-includes"),
                OsStr::new("--null"),
                OsStr::new("--list"),
            ],
            &[],
        )?;
        for entry in nul_fields(&settings)? {
            let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
            if matches!(
                key,
                "core.fsmonitor"
                    | "core.sshcommand"
                    | "core.pager"
                    | "core.alternaterefscommand"
                    | "diff.external"
                    | "include.path"
            ) || key.starts_with("includeif.")
                || key.starts_with("filter.") && key.ends_with(".process")
                || key.starts_with("remote.") && key.ends_with(".promisor")
                || key.starts_with("extensions.")
                    && !matches!(
                        (key, value),
                        ("extensions.objectformat", "sha1" | "sha256")
                            | ("extensions.refstorage", "files")
                    )
            {
                return Err(io::Error::other("unsupported Git config"));
            }
        }
        Ok(())
    }
}

pub(super) fn source_dir(path: &Path) -> io::Result<PathBuf> {
    let root = path.canonicalize()?;
    let dot_git = root.join(".git");
    let dir = match fs::symlink_metadata(&dot_git) {
        Ok(metadata) if metadata.is_dir() => dot_git,
        Ok(_) => return Err(io::Error::other("expected a local .git directory")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => root,
        Err(error) => return Err(error),
    };
    for name in ["objects", "objects/info", "objects/pack", "refs"] {
        if !fs::symlink_metadata(dir.join(name))?.is_dir() {
            return Err(io::Error::other("expected a self-contained Git repository"));
        }
    }
    for name in [
        "commondir",
        "shallow",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        match fs::symlink_metadata(dir.join(name)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
            Ok(_) => return Err(io::Error::other("unsupported Git repository layout")),
        }
    }
    Ok(dir)
}

pub(super) fn is_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn nul_fields(bytes: &[u8]) -> io::Result<impl Iterator<Item = &str>> {
    let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    let text = if text.is_empty() {
        text
    } else {
        text.strip_suffix('\0')
            .ok_or_else(|| io::Error::other("unterminated Git output"))?
    };
    Ok(text.split_terminator('\0'))
}

fn run(mut command: Command, mut input: &[u8], deadline: Instant) -> io::Result<Vec<u8>> {
    if Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    let (out, out_writer) = io::pipe()?;
    let (err, err_writer) = io::pipe()?;
    let (in_reader, in_writer) = io::pipe()?;
    for fd in [out.as_fd(), err.as_fd(), in_writer.as_fd()] {
        fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    }
    command
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::from(in_reader)
        })
        .stdout(out_writer)
        .stderr(err_writer)
        .process_group(0);
    let mut child = command.spawn()?;
    drop(command);

    let pid = Pid::from_child(&child);
    let mut pipes = [Some(out), Some(err)];
    let mut writer = (!input.is_empty()).then_some(in_writer);
    let mut stdout = Vec::new();
    let mut total = 0;
    let mut exited = false;
    let capture = (|| {
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or(io::ErrorKind::TimedOut)?;
            if !exited
                && waitid(
                    WaitId::Pid(pid),
                    WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
                )?
                .is_some()
            {
                // Keep the group leader unreaped until its group has been signaled.
                let _ = kill_process_group(pid, Signal::KILL);
                exited = true;
                writer = None;
            }
            if exited && pipes.iter().all(Option::is_none) {
                return Ok(());
            }
            let mut fds = pipes
                .iter()
                .flatten()
                .map(|fd| PollFd::new(fd, PollFlags::IN))
                .collect::<Vec<_>>();
            if let Some(fd) = &writer {
                fds.push(PollFd::new(fd, PollFlags::OUT));
            }
            let timeout = Timespec::try_from(remaining.min(Duration::from_millis(50)))
                .map_err(io::Error::other)?;
            match poll(&mut fds, Some(&timeout)) {
                Err(rustix::io::Errno::INTR) => continue,
                result => {
                    result?;
                }
            }
            let mut ready = fds.iter().map(|fd| !fd.revents().is_empty());
            let readable = pipes
                .each_ref()
                .map(|pipe| pipe.is_some() && ready.next().unwrap_or(false));
            let writable = ready.next().unwrap_or(false);
            for (index, pipe) in pipes.iter_mut().enumerate() {
                if !readable[index] {
                    continue;
                }
                let mut chunk = [0; 8192];
                match pipe.as_mut().expect("polled pipe").read(&mut chunk) {
                    Ok(0) => *pipe = None,
                    Ok(read) => {
                        total += read;
                        if total > OUTPUT_LIMIT {
                            return Err(io::Error::other("Git output exceeds 4 MiB"));
                        }
                        if index == 0 {
                            stdout.extend_from_slice(&chunk[..read]);
                        }
                    }
                    Err(error) if retryable(&error) => (),
                    Err(error) => return Err(error),
                }
            }
            if let Some(pipe) = writer.as_mut().filter(|_| writable) {
                match pipe.write(input) {
                    Ok(written) => {
                        input = &input[written..];
                        if input.is_empty() {
                            writer = None;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => writer = None,
                    Err(error) if retryable(&error) => (),
                    Err(error) => return Err(error),
                }
            }
        }
    })();
    if !exited {
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let status = child.wait()?;
    capture?;
    if !status.success() {
        return Err(io::Error::other("Git command failed"));
    }
    Ok(stdout)
}

fn retryable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}
