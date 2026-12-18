use fleet_store::private::PrivateDir;
use fleet_types::{reject_secret_like, Bounded, Hex, Text, Version};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{decode, read_optional, Error, Result};

pub(crate) const INPUT_LIMIT: usize = 64 * 1024;
const LINE_LIMIT: usize = 512;
const BATCH_LIMIT: usize = 32;

pub(crate) type Excerpts = Bounded<Excerpt, BATCH_LIMIT>;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

impl Level {
    fn error_class(self) -> bool {
        matches!(self, Self::Error | Self::Fatal)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Excerpt {
    seq: u64,
    level: Level,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    schema: Version,
    entries: Bounded<Excerpt, 128>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoredExcerpt {
    pub seq: u64,
    level: Level,
    text: Text<4096>,
}

impl Excerpt {
    fn valid(&self) -> bool {
        self.seq != 0 && self.text.len() <= LINE_LIMIT
    }

    pub(crate) fn escaped(&self) -> Result<StoredExcerpt> {
        reject_secret_like(&self.text).map_err(|_| Error::Record)?;
        let mut text = String::new();
        for ch in self.text.chars() {
            match ch {
                '<' | '>' | '&' | '@' => text.extend(ch.escape_unicode()),
                '\\' => text.extend(ch.escape_default()),
                ' '..='~' => text.push(ch),
                _ => text.extend(ch.escape_default()),
            }
        }
        Ok(StoredExcerpt {
            seq: self.seq,
            level: self.level,
            text: Text::new(text).map_err(|_| Error::Record)?,
        })
    }
}

pub(crate) fn load(home: &PrivateDir) -> Result<Option<Excerpts>> {
    let Some(bytes) = read_optional(home, "log-excerpts.json", INPUT_LIMIT)? else {
        return Ok(None);
    };
    let Input {
        schema: Version,
        entries,
    } = decode(&bytes, INPUT_LIMIT)?;
    if !entries.iter().all(Excerpt::valid) || !ordered(&entries) {
        return Err(Error::Record);
    }
    let tail: Vec<_> = entries
        .iter()
        .filter(|row| {
            row.level.error_class()
                && reject_secret_like(&row.text).is_ok()
                && row.escaped().is_ok()
        })
        .rev()
        .take(BATCH_LIMIT)
        .cloned()
        .collect();
    if tail.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        Bounded::new(tail.into_iter().rev().collect()).map_err(|_| Error::Record)?,
    ))
}

pub(crate) fn digest(excerpts: Option<&Excerpts>) -> Result<Option<Hex<32>>> {
    let Some(rows) = excerpts else {
        return Ok(None);
    };
    if rows.is_empty()
        || !ordered(rows)
        || !rows.iter().all(|row| {
            row.valid() && row.level.error_class() && reject_secret_like(&row.text).is_ok()
        })
    {
        return Err(Error::Record);
    }
    let bytes = serde_json::to_vec(rows).map_err(|_| Error::Record)?;
    Ok(Some(Hex::new(Sha256::digest(bytes).into())))
}

fn ordered(rows: &[Excerpt]) -> bool {
    rows.windows(2).all(|pair| pair[0].seq < pair[1].seq)
}
