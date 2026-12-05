use std::path::Path;

use chrono::{DateTime, FixedOffset, Utc};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use super::git::{is_oid, nul_fields, Git, OUTPUT_LIMIT};
use super::{Failure, MAX_BYTES};

const BLOB_LIMIT: usize = 2 * 1024 * 1024;

pub struct Policy {
    author: String,
    min: DateTime<FixedOffset>,
    max: DateTime<FixedOffset>,
    pub(super) max_bytes: u64,
    max_lines: u64,
    frozen: GlobSet,
}

impl Policy {
    pub fn new(
        author: String,
        date_min: &str,
        date_max: &str,
        max_bytes: u64,
        max_lines: u64,
        frozen: Vec<String>,
    ) -> Result<Self, Failure> {
        let parse = |date| DateTime::parse_from_rfc3339(date).map_err(|_| Failure::Policy);
        let min = parse(date_min)?;
        let max = parse(date_max)?;
        if min > max
            || !(1..=MAX_BYTES).contains(&max_bytes)
            || author.is_empty()
            || author.len() > 256
            || author.chars().any(char::is_whitespace)
            || frozen.len() > 64
        {
            return Err(Failure::Policy);
        }
        let mut rules = GlobSetBuilder::new();
        for pattern in frozen {
            if pattern.is_empty() || pattern.len() > 256 || pattern.starts_with('/') {
                return Err(Failure::Policy);
            }
            rules.add(
                GlobBuilder::new(&pattern)
                    .literal_separator(true)
                    .build()
                    .map_err(|_| Failure::Policy)?,
            );
        }
        Ok(Self {
            author,
            min,
            max,
            max_bytes,
            max_lines,
            frozen: rules.build().map_err(|_| Failure::Policy)?,
        })
    }

    pub(super) fn check_commits<'a>(&self, commits: &'a [u8]) -> Result<Vec<&'a str>, Failure> {
        let fields: Vec<_> = nul_fields(commits).map_err(|_| Failure::History)?.collect();
        let (records, extra) = fields.as_chunks::<5>();
        if records.is_empty() || !extra.is_empty() || records.iter().any(|row| !is_oid(row[0])) {
            return Err(Failure::History);
        }
        for &[_, author, committer, _, _] in records {
            if author != self.author || committer != self.author {
                return Err(Failure::Author);
            }
        }
        for &[_, _, _, authored, committed] in records {
            for date in [authored, committed] {
                let date = date
                    .parse()
                    .ok()
                    .and_then(DateTime::<Utc>::from_timestamp_secs)
                    .ok_or(Failure::Date)?;
                if date < self.min || date > self.max {
                    return Err(Failure::Date);
                }
            }
        }
        Ok(records.iter().map(|row| row[0]).collect())
    }

    pub(super) fn check_size(&self, git: &Git<'_>, dir: &Path, head: &str) -> Result<(), Failure> {
        let listing = git
            .run(dir, "ls-tree", ["-r", "-l", "-z", head, "--"], &[])
            .map_err(|_| Failure::SizeCheck)?;
        let mut blobs = Vec::new();
        for entry in nul_fields(&listing).map_err(|_| Failure::SizeCheck)? {
            let (header, _) = entry.split_once('\t').ok_or(Failure::SizeCheck)?;
            let fields: Vec<_> = header.split_ascii_whitespace().collect();
            match fields.as_slice() {
                [_, "blob", oid, size] if is_oid(oid) => {
                    let size = size.parse().map_err(|_| Failure::SizeCheck)?;
                    if size > BLOB_LIMIT {
                        return Err(Failure::Size);
                    }
                    blobs.push(Blob { oid, size });
                }
                [_, "commit", oid, "-"] if is_oid(oid) => (),
                _ => return Err(Failure::SizeCheck),
            }
        }

        let mut total = 0;
        let mut remaining = blobs.as_slice();
        while !remaining.is_empty() {
            let mut available = OUTPUT_LIMIT - 8192;
            let count = remaining
                .iter()
                .take_while(|blob| {
                    available.checked_sub(blob.size + 100).is_some_and(|left| {
                        available = left;
                        true
                    })
                })
                .count();
            let (batch, rest) = remaining.split_at(count);
            total += count_lines(git, dir, batch)?;
            if total > self.max_lines {
                return Err(Failure::Size);
            }
            remaining = rest;
        }
        Ok(())
    }

    pub(super) fn check_frozen(
        &self,
        git: &Git<'_>,
        dir: &Path,
        ids: &[&str],
    ) -> Result<(), Failure> {
        if self.frozen.is_empty() {
            return Ok(());
        }
        let mut input = ids.join("\n");
        input.push('\n');
        let output = git
            .run(
                dir,
                "diff-tree",
                [
                    "--stdin",
                    "--root",
                    "-m",
                    "-r",
                    "--no-commit-id",
                    "--name-only",
                    "-z",
                    "--no-renames",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--ignore-submodules=none",
                ],
                input.as_bytes(),
            )
            .map_err(|_| Failure::FrozenCheck)?;
        let mut paths = nul_fields(&output).map_err(|_| Failure::FrozenCheck)?;
        if paths.any(|path| self.frozen.is_match(path)) {
            return Err(Failure::Frozen);
        }
        Ok(())
    }
}

struct Blob<'a> {
    oid: &'a str,
    size: usize,
}

fn count_lines(git: &Git<'_>, dir: &Path, blobs: &[Blob<'_>]) -> Result<u64, Failure> {
    let mut input = String::new();
    for blob in blobs {
        input.push_str(blob.oid);
        input.push('\n');
    }
    let output = git
        .run(dir, "cat-file", ["--batch"], input.as_bytes())
        .map_err(|_| Failure::SizeCheck)?;
    let mut remaining = output.as_slice();
    let mut total = 0;
    for blob in blobs {
        let newline = remaining
            .iter()
            .position(|&b| b == b'\n')
            .ok_or(Failure::SizeCheck)?;
        let (header, body) = remaining.split_at(newline);
        if header != format!("{} blob {}", blob.oid, blob.size).as_bytes() {
            return Err(Failure::SizeCheck);
        }
        let (data, tail) = body[1..]
            .split_at_checked(blob.size)
            .ok_or(Failure::SizeCheck)?;
        remaining = tail.strip_prefix(b"\n").ok_or(Failure::SizeCheck)?;
        if !data.contains(&0) {
            total += data.iter().filter(|&&b| b == b'\n').count() as u64;
            total += u64::from(data.last().is_some_and(|&b| b != b'\n'));
        }
    }
    if !remaining.is_empty() {
        return Err(Failure::SizeCheck);
    }
    Ok(total)
}
