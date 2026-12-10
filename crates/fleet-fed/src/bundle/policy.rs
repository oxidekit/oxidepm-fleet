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

#[cfg(test)]
mod tests {
    use super::*;
    /// Shared RFC 3339 inputs with the instant each names, or null when refused.
    fn timestamp_cases() -> Vec<(String, Option<(i64, u32)>)> {
        let rows: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fleet-types/tests/fixtures/rfc3339.json"
        ))
        .unwrap();
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["input"].as_str().unwrap().to_owned(),
                    serde_json::from_value(row["instant"].clone()).unwrap(),
                )
            })
            .collect()
    }

    const EARLIEST: &str = "0000-01-01T00:00:00+23:59";
    const LATEST: &str = "9999-12-31T23:59:60.999999999-23:59";
    const LAST_SECOND: i64 = 253_402_387_139;

    fn policy(min: &str, max: &str) -> Result<Policy, Failure> {
        Policy::new("a@b".into(), min, max, 1, 1, Vec::new())
    }

    fn dated(policy: &Policy, seconds: i64) -> bool {
        let oid = "a".repeat(40);
        let record = format!("{oid}\0a@b\0a@b\0{seconds}\0{seconds}\0");
        policy.check_commits(record.as_bytes()).is_ok()
    }

    #[test]
    fn date_limits_accept_the_pinned_rfc3339_forms() {
        for (input, instant) in timestamp_cases() {
            let accepted = instant.is_some();
            assert_eq!(policy(&input, LATEST).is_ok(), accepted, "min {input:?}");
            assert_eq!(policy(EARLIEST, &input).is_ok(), accepted, "max {input:?}");
        }
    }

    #[test]
    fn commit_dates_are_compared_with_the_exact_limit_instants() {
        for (input, instant) in timestamp_cases() {
            let Some((seconds, nanos)) = instant else {
                continue;
            };
            let from = policy(&input, LATEST).unwrap();
            assert!(!dated(&from, seconds - 1), "{input:?}");
            assert_eq!(dated(&from, seconds), nanos == 0, "{input:?}");
            // Likewise, some inputs sit in the last second the upper limit allows.
            assert_eq!(
                dated(&from, seconds + 1),
                seconds < LAST_SECOND,
                "{input:?}"
            );
            let until = policy(EARLIEST, &input).unwrap();
            // One input is the lower limit itself, so nothing earlier is in the window.
            assert_eq!(dated(&until, seconds - 1), input != EARLIEST, "{input:?}");
            assert!(dated(&until, seconds), "{input:?}");
            assert!(!dated(&until, seconds + 1), "{input:?}");
        }
    }

    #[test]
    fn commit_dates_beyond_any_calendar_are_refused() {
        let policy = policy(EARLIEST, LATEST).unwrap();
        for seconds in [i64::MIN, i64::MAX, 8_210_266_876_800, 253_402_387_200] {
            assert!(!dated(&policy, seconds), "{seconds}");
        }
        assert!(dated(&policy, LAST_SECOND));
    }

    #[test]
    fn date_limits_are_ordered_by_instant_across_offsets() {
        for (earlier, later) in [
            ("2026-01-01T01:00:00+01:00", "2026-01-01T00:00:01Z"),
            ("2025-12-31T23:00:00-02:00", "2026-01-01T02:00:00+00:59"),
            ("2026-01-01T00:00:00.1Z", "2026-01-01T00:00:00.2Z"),
            ("2026-01-01T00:00:00.999999999Z", "2026-01-01T00:00:01Z"),
            ("2025-12-31T23:59:59.999999999Z", "2025-12-31T23:59:60Z"),
            ("2025-12-31T23:59:60.999999999Z", "2026-01-01T00:00:00Z"),
        ] {
            assert!(policy(earlier, later).is_ok(), "{earlier} {later}");
            assert!(policy(later, earlier).is_err(), "{later} {earlier}");
        }
        for (one, same) in [
            ("2026-01-01T01:00:00+01:00", "2026-01-01T00:00:00Z"),
            ("2025-12-31T17:00:00-07:00", "2026-01-01t00:00:00+00:00"),
            (
                "2026-01-01T00:00:00.0000000019Z",
                "2026-01-01 00:00:00.000000001z",
            ),
        ] {
            assert!(policy(one, same).is_ok(), "{one} {same}");
            assert!(policy(same, one).is_ok(), "{same} {one}");
        }
    }
}
