use std::io::Write;
use std::num::NonZeroU64;

use chrono::DateTime;
use fleet_store::private::PrivateDir;
use fleet_store::{ObservationTiming, Store, StoreError};
use fleet_types::{
    Activity, Bounded, GuardState, Health, HostStatus, Label, LaneCounts, LaneState, Session,
    Version,
};
use serde::Deserialize;

use crate::registry::Registry;
use crate::sign::{HostKey, Signed};
use crate::{decode, encode, read_optional, Error, Result};

const DOMAIN: &[u8] = b"oxidepm-fleet-status-v1";
const FILE: &str = "export.json";
pub const MAX_EXPORT: usize = 128 * 1024;
const MAX_LIFETIME: u64 = 300;
const CLOCK_SKEW: u64 = 30;

pub type SignedStatus = Signed<HostStatus>;

pub fn publish(home: &PrivateDir, registry: &Registry, now: u64) -> Result<SignedStatus> {
    let _lock = home.lock(".export.lock")?;
    let key = HostKey::load(home)?;
    let generation = match read_optional(home, FILE, MAX_EXPORT)? {
        Some(bytes) => {
            let previous: SignedStatus = decode(&bytes, MAX_EXPORT)?;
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
    let snapshot = key.sign(DOMAIN, collect(home, &registry.local, generation, now)?)?;
    home.replace(FILE, &encode(&snapshot, MAX_EXPORT)?)?;
    Ok(snapshot)
}

pub fn emit(home: &PrivateDir, now: u64, mut out: impl Write) -> Result<()> {
    let bytes = read_optional(home, FILE, MAX_EXPORT)?.ok_or(Error::MissingExport)?;
    let snapshot: SignedStatus = decode(&bytes, MAX_EXPORT)?;
    check_status(&snapshot.payload, now)?;
    out.write_all(&encode(&snapshot, MAX_EXPORT)?)?;
    Ok(())
}

pub fn verify(
    bytes: &[u8],
    registry: &Registry,
    expected: &Label,
    now: u64,
) -> Result<SignedStatus> {
    let peer = registry.peer(expected)?;
    let snapshot: SignedStatus = decode(bytes, MAX_EXPORT)?;
    if &snapshot.payload.host != expected {
        return Err(Error::Host);
    }
    snapshot.verify(DOMAIN, &peer.signing_key)?;
    check_status(&snapshot.payload, now)?;
    Ok(snapshot)
}

fn check_status(status: &HostStatus, now: u64) -> Result<()> {
    if status.presence.iter().any(|row| {
        row.host != status.host
            || row.model.is_some()
            || row.account_label.is_some()
            || row.identity_checked_at.is_some()
    }) {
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
    let health = read_optional(home, "health.json", 4096)?
        .as_deref()
        .map(|bytes| decode::<HealthSample>(bytes, 4096))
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
        surviving_processes: health.map_or(0, |sample| sample.surviving_processes),
        generation,
        issued_at: now,
        expires_at: now.checked_add(MAX_LIFETIME).ok_or(Error::Time)?,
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
    let written = DateTime::parse_from_rfc3339(&sample.written_at).map_err(|_| Error::Record)?;
    let written = u64::try_from(written.timestamp()).map_err(|_| Error::Record)?;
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
