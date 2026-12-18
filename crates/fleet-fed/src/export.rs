use std::io::Write;
use std::num::NonZeroU64;

use fleet_store::private::PrivateDir;
use fleet_store::{ObservationTiming, Store, StoreError};
use fleet_types::time::Rfc3339;
use fleet_types::{
    Activity, Bounded, GuardState, Health, Hex, HostStatus, Label, LaneCounts, LaneState,
    Resources, Session, Version,
};
use serde::{Deserialize, Serialize};

use crate::collector::excerpts::{self, Excerpts, StoredExcerpt};
use crate::registry::Registry;
use crate::sign::{HostKey, Signed};
use crate::{decode, encode, read_optional, Error, Result};

const DOMAIN: &[u8] = b"oxidepm-fleet-status-v1";
const FILE: &str = "export.json";
const MAX_STATUS: usize = 128 * 1024;
pub const MAX_EXPORT: usize = MAX_STATUS + excerpts::INPUT_LIMIT;
const MAX_DISKS: usize = 32;
const MAX_LIFETIME: u64 = 300;
const CLOCK_SKEW: u64 = 30;

pub type SignedStatus = Signed<HostStatus>;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Export {
    payload: HostStatus,
    signature: Hex<64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    excerpts: Option<Excerpts>,
}

impl Export {
    fn into_status(self) -> SignedStatus {
        Signed {
            payload: self.payload,
            signature: self.signature,
        }
    }

    fn check_excerpts(&self) -> Result<()> {
        if excerpts::digest(self.excerpts.as_ref())? != self.payload.excerpt_digest {
            return Err(Error::Record);
        }
        Ok(())
    }
}

pub fn publish(home: &PrivateDir, registry: &Registry, now: u64) -> Result<SignedStatus> {
    let _lock = home.lock(".export.lock")?;
    let key = HostKey::load(home)?;
    let generation = match read_optional(home, FILE, MAX_EXPORT)? {
        Some(bytes) => {
            let previous = decode::<Export>(&bytes, MAX_EXPORT)?.into_status();
            previous.verify(DOMAIN, &key.public_key())?;
            if previous.payload.host != registry.local || now < previous.payload.issued_at {
                return Err(Error::Time);
            }
            previous
                .payload
                .generation
                .checked_add(1)
                .ok_or(Error::Time)?
        }
        None => 1,
    };
    let excerpts = excerpts::load(home)?;
    let mut status = collect(home, &registry.local, generation, now)?;
    status.excerpt_digest = excerpts::digest(excerpts.as_ref())?;
    check_status(&status, now)?;
    let snapshot = key.sign(DOMAIN, status)?;
    let _ = encode(&snapshot, MAX_STATUS)?;
    let wire = Export {
        payload: snapshot.payload,
        signature: snapshot.signature,
        excerpts,
    };
    home.replace(FILE, &encode(&wire, MAX_EXPORT)?)?;
    Ok(wire.into_status())
}

pub fn emit(home: &PrivateDir, now: u64, mut out: impl Write) -> Result<()> {
    let bytes = read_optional(home, FILE, MAX_EXPORT)?.ok_or(Error::MissingExport)?;
    let snapshot: Export = decode(&bytes, MAX_EXPORT)?;
    check_status(&snapshot.payload, now)?;
    snapshot.check_excerpts()?;
    out.write_all(&encode(&snapshot, MAX_EXPORT)?)?;
    Ok(())
}

pub fn verify(
    bytes: &[u8],
    registry: &Registry,
    expected: &Label,
    now: u64,
) -> Result<SignedStatus> {
    let export: Export = decode(bytes, MAX_EXPORT)?;
    if export.excerpts.is_some() {
        export.check_excerpts()?;
    }
    verify_status(export.into_status(), registry, expected, now)
}

pub(crate) fn verified_export(
    bytes: &[u8],
    registry: &Registry,
    expected: &Label,
    now: u64,
) -> Result<(SignedStatus, Vec<StoredExcerpt>)> {
    let export: Export = decode(bytes, MAX_EXPORT)?;
    export.check_excerpts()?;
    let excerpts = export.excerpts;
    let snapshot = Signed {
        payload: export.payload,
        signature: export.signature,
    };
    let status = verify_status(snapshot, registry, expected, now)?;
    let logs = excerpts
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(excerpts::Excerpt::escaped)
        .collect::<Result<Vec<_>>>()?;
    Ok((status, logs))
}

fn verify_status(
    snapshot: SignedStatus,
    registry: &Registry,
    expected: &Label,
    now: u64,
) -> Result<SignedStatus> {
    let peer = registry.peer(expected)?;
    if &snapshot.payload.host != expected {
        return Err(Error::Host);
    }
    let _ = encode(&snapshot, MAX_STATUS)?;
    snapshot.verify(DOMAIN, &peer.signing_key)?;
    check_status(&snapshot.payload, now)?;
    Ok(snapshot)
}

fn check_status(status: &HostStatus, now: u64) -> Result<()> {
    if status
        .resources
        .as_ref()
        .is_some_and(|r| r.disks.len() > MAX_DISKS)
        || status.presence.iter().any(|row| {
            row.host != status.host
                || row.model.is_some()
                || row.account_label.is_some()
                || row.identity_checked_at.is_some()
        })
    {
        return Err(Error::Record);
    }
    if status.generation == 0
        || status.issued_at > now.saturating_add(CLOCK_SKEW)
        || !(status.issued_at < status.expires_at
            && status.expires_at <= status.issued_at.saturating_add(MAX_LIFETIME))
        || status.expires_at <= now
    {
        return Err(Error::Time);
    }
    Ok(())
}

fn collect(home: &PrivateDir, local: &Label, generation: u64, now: u64) -> Result<HostStatus> {
    let mut lanes = LaneCounts {
        running: 0,
        waiting: 0,
        held: 0,
    };
    let mut presence = Vec::new();
    match Store::open_read_only(home.path()) {
        Ok(store) => {
            let timing = ObservationTiming::for_poll(NonZeroU64::new(30).expect("positive poll"));
            for entry in store
                .observations(now, timing)?
                .into_iter()
                .filter(|entry| !entry.stale)
            {
                match entry.lane.state {
                    LaneState::Running | LaneState::Building | LaneState::Starting => {
                        lanes.running = lanes.running.saturating_add(1);
                    }
                    LaneState::Queued | LaneState::Waiting | LaneState::Backoff => {
                        lanes.waiting = lanes.waiting.saturating_add(1);
                    }
                    LaneState::Held => lanes.held = lanes.held.saturating_add(1),
                    _ => (),
                }
            }
            let (rows, through) = store.sessions(now)?;
            for row in rows.into_iter().filter(|row| &row.host == local) {
                let fresh = row.fresh_until.is_some_and(|expiry| expiry > through);
                presence.push(Session {
                    schema: Version,
                    host: local.clone(),
                    lane: row.lane,
                    participant: row.participant,
                    state: if fresh { row.state } else { Activity::Unknown },
                    model: None,
                    account_label: None,
                    identity: row.identity,
                    identity_checked_at: None,
                    beat_at: row.beat_at,
                });
            }
        }
        Err(StoreError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    const HEALTH_LIMIT: usize = 16 * 1024;
    let health = read_optional(home, "health.json", HEALTH_LIMIT)?
        .as_deref()
        .map(|bytes| decode::<HealthSample>(bytes, HEALTH_LIMIT))
        .transpose()?
        .filter(|sample| sample.observed_at <= now && now - sample.observed_at < MAX_LIFETIME);
    Ok(HostStatus {
        schema: Version,
        host: local.clone(),
        lanes,
        presence: Bounded::new(presence).map_err(|_| Error::Record)?,
        health: health
            .as_ref()
            .map_or(Health::Unknown, |sample| sample.health),
        guard: guard(home, now)?,
        push_blocked: health.as_ref().and_then(|sample| sample.push_blocked),
        push_block_lines: health.as_ref().and_then(|sample| sample.push_block_lines),
        surviving_processes: health
            .as_ref()
            .map_or(0, |sample| sample.surviving_processes),
        generation,
        issued_at: now,
        expires_at: now.checked_add(MAX_LIFETIME).ok_or(Error::Time)?,
        resources: health.and_then(|sample| sample.resources),
        excerpt_digest: None,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HealthSample {
    #[serde(rename = "schema")]
    _schema: Version,
    observed_at: u64,
    health: Health,
    push_blocked: Option<bool>,
    push_block_lines: Option<u32>,
    surviving_processes: u32,
    resources: Option<Resources>,
}

// Guard publishes additional fields for its own clients. Only this projection is read.
#[derive(Deserialize)]
struct GuardSample {
    #[serde(rename = "schema_version")]
    _schema: Version,
    written_at: String,
    interval_seconds: u64,
    max_age_seconds: Option<u64>,
    state: GuardMode,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum GuardMode {
    Ok,
    Throttle,
    Freeze,
}

fn guard(home: &PrivateDir, now: u64) -> Result<GuardState> {
    let Some(bytes) = read_optional(home, "guard-status.json", 256 * 1024)? else {
        return Ok(GuardState::Unknown);
    };
    let sample: GuardSample = decode(&bytes, 256 * 1024)?;
    let written = Rfc3339::parse(&sample.written_at).ok_or(Error::Record)?;
    let written = u64::try_from(written.unix_seconds()).map_err(|_| Error::Record)?;
    let age_limit = sample
        .max_age_seconds
        .unwrap_or_else(|| sample.interval_seconds.saturating_mul(3));
    if written > now || now - written >= age_limit {
        return Ok(GuardState::Unknown);
    }
    Ok(match sample.state {
        GuardMode::Ok => GuardState::Open,
        GuardMode::Throttle | GuardMode::Freeze => GuardState::Held,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Shared RFC 3339 inputs with the instant each names, or null when refused.
    fn timestamp_cases() -> Vec<(String, Option<(i64, u32)>)> {
        let rows: serde_json::Value = serde_json::from_str(include_str!(
            "../../fleet-types/tests/fixtures/rfc3339.json"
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

    #[test]
    fn guard_sample_age_follows_the_second_the_timestamp_names() {
        let temp = tempfile::tempdir().unwrap();
        let home = PrivateDir::create(&temp.path().join("home")).unwrap();
        for (input, instant) in timestamp_cases() {
            let sample = serde_json::json!({
                "schema_version": 1, "written_at": input, "interval_seconds": 1,
                "max_age_seconds": 1, "state": "ok",
            });
            home.replace("guard-status.json", &serde_json::to_vec(&sample).unwrap())
                .unwrap();
            let Some(seconds) = instant.and_then(|(seconds, _)| u64::try_from(seconds).ok()) else {
                assert!(matches!(guard(&home, 0), Err(Error::Record)), "{input:?}");
                continue;
            };
            let state = |now| guard(&home, now).unwrap();
            assert!(matches!(state(seconds), GuardState::Open), "{input:?}");
            assert!(
                matches!(state(seconds + 1), GuardState::Unknown),
                "{input:?}"
            );
            if let Some(before) = seconds.checked_sub(1) {
                assert!(matches!(state(before), GuardState::Unknown), "{input:?}");
            }
        }
    }
}
