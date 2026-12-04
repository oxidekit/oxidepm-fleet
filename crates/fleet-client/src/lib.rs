include!("../../../platform.rs");

mod transport;

use std::future::Future;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use chrono::DateTime;
use fleet_store::{ObservationTiming, Store};
use fleet_types::{Lane, LaneState};
use futures_util::{stream, Stream, StreamExt};
use serde::{Deserialize, Serialize};

pub use transport::{CliSource, HttpSource};

const MAX_BODY: usize = 4 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(5);
const PROTOCOL: &str = "oxidepm.v1";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("unsupported view contract version {0} (this build knows: 1)")]
    Version(i64),
    #[error("invalid view response")]
    Invalid,
    #[error("view source is unavailable")]
    Unavailable,
    #[error("view response exceeds its size limit")]
    TooLarge,
    #[error("view endpoint must be an HTTP origin on 127.0.0.1")]
    Endpoint,
    #[error("live View API access requires an approved read-only source")]
    LiveDisabled,
    #[error("view key must be a private regular file owned by the current user")]
    Key,
    #[error(transparent)]
    Store(#[from] fleet_store::StoreError),
}

pub type Result<T> = std::result::Result<T, Error>;
pub type Events = Pin<Box<dyn Stream<Item = Result<Event>> + Send>>;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub schema: i64,
    pub generated_at: String,
    pub lanes: Vec<Lane>,
    pub edges: Vec<Edge>,
    pub sources: SnapshotSources,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SnapshotSources {
    pub daemon: DaemonStatus,
    pub lanes: LaneSources,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DaemonStatus {
    Ok,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LaneSourceStatus {
    Ok,
    Missing,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LaneSources {
    pub status: LaneSourceStatus,
    pub files: u16,
    pub rejected: u64,
    pub redacted_keys: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    Event {
        seq: u64,
        #[serde(default)]
        dropped_before: u64,
    },
    Lagged {
        missed: u64,
    },
}

impl Snapshot {
    pub fn from_http(bytes: &[u8]) -> Result<Self> {
        let document = json(bytes)?;
        Self::decode(document)
    }

    pub fn from_cli(bytes: &[u8]) -> Result<Self> {
        let mut reply = json(bytes)?;
        if reply["exit_code"].as_u64() != Some(0) {
            return Err(Error::Unavailable);
        }
        Self::decode(reply["result"].take())
    }

    fn decode(document: serde_json::Value) -> Result<Self> {
        match document["schema"].as_i64() {
            Some(1) => (),
            Some(other) => return Err(Error::Version(other)),
            None => return Err(Error::Invalid),
        }
        let snapshot: Self = serde_json::from_value(document).map_err(|_| Error::Invalid)?;
        let date = |value: &str| DateTime::parse_from_rfc3339(value).is_ok();
        let mut names = std::collections::BTreeSet::new();
        if !date(&snapshot.generated_at)
            || snapshot.sources.lanes.files > 256
            || snapshot.lanes.iter().any(|lane| {
                lane.name.is_empty()
                    || !names.insert(&lane.name)
                    || lane.state != LaneState::Running
                        && lane.wait_reason.as_deref().is_none_or(str::is_empty)
                    || lane.hold_until.as_deref().is_some_and(|at| !date(at))
                    || lane.stale_since.as_deref().is_some_and(|at| !date(at))
                    || lane
                        .last_commit
                        .as_ref()
                        .is_some_and(|commit| !date(&commit.at))
                    || lane
                        .tree
                        .as_ref()
                        .is_some_and(|tree| tree.cpu_percent < 0.0)
            })
        {
            return Err(Error::Invalid);
        }
        if snapshot.sources.daemon != DaemonStatus::Ok {
            return Err(Error::Unavailable);
        }
        Ok(snapshot)
    }
}

fn json(bytes: &[u8]) -> Result<serde_json::Value> {
    if bytes.len() > MAX_BODY {
        return Err(Error::TooLarge);
    }
    serde_json::from_slice(bytes).map_err(|_| Error::Invalid)
}

pub trait Source {
    fn snapshot(&self) -> impl Future<Output = Result<Snapshot>>;
    /// Polling-only sources return None. Other sources connect before returning the stream.
    fn events(&self) -> impl Future<Output = Result<Option<Events>>>;
}

pub struct FixtureSource {
    snapshot: PathBuf,
    events: Option<PathBuf>,
}

impl FixtureSource {
    pub fn new(snapshot: PathBuf, events: Option<PathBuf>) -> Self {
        Self { snapshot, events }
    }
}

impl Source for FixtureSource {
    async fn snapshot(&self) -> Result<Snapshot> {
        Snapshot::from_http(&read_fixture(&self.snapshot)?)
    }

    async fn events(&self) -> Result<Option<Events>> {
        let Some(path) = &self.events else {
            return Ok(None);
        };
        let bytes = read_fixture(path)?;
        let frames = bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).map_err(|_| Error::Invalid))
            .collect::<Vec<_>>();
        Ok(Some(Box::pin(
            stream::iter(frames).chain(stream::pending()),
        )))
    }
}

pub fn read_fixture(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .map_err(|_| Error::Unavailable)?;
    if !file.metadata().map_err(|_| Error::Unavailable)?.is_file() {
        return Err(Error::Invalid);
    }
    let mut bytes = Vec::new();
    file.take(MAX_BODY as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Unavailable)?;
    if bytes.len() > MAX_BODY {
        return Err(Error::TooLarge);
    }
    Ok(bytes)
}

pub async fn observe_once(
    source: &impl Source,
    store: &mut Store,
    now: u64,
    timing: ObservationTiming,
) -> Result<()> {
    match source.snapshot().await {
        Ok(snapshot) => Ok(store.record_observations(&snapshot.lanes, now)?),
        Err(error) => {
            store.record_observation_failure(now, timing)?;
            Err(error)
        }
    }
}

#[derive(Default, Debug)]
pub struct StreamProgress {
    seq: Option<u64>,
    pub discontinuities: u64,
    pub daemon_drops: u64,
    pub client_lag: u64,
}

impl StreamProgress {
    pub fn receive(&mut self, event: Event) {
        match event {
            Event::Event {
                seq,
                dropped_before,
            } => {
                if self
                    .seq
                    .replace(seq)
                    .is_some_and(|prev| prev.checked_add(1) != Some(seq))
                {
                    self.discontinuities = self.discontinuities.saturating_add(1);
                }
                self.daemon_drops = self.daemon_drops.saturating_add(dropped_before);
            }
            Event::Lagged { missed } => self.client_lag = self.client_lag.saturating_add(missed),
        }
    }
}

/// Run the observer until its caller cancels it. Events only schedule snapshot reads.
pub async fn follow(
    source: &impl Source,
    store: &mut Store,
    now: impl Fn() -> u64,
    poll: NonZeroU64,
    timing: ObservationTiming,
) -> Result<()> {
    let (notify, mut next) = tokio::sync::watch::channel(0u64);
    let poll_duration = Duration::from_secs(poll.get());
    let events = watch_events(source, notify);
    let refresh = async {
        // The producer signals after the first subscription attempt.
        if next.changed().await.is_err() {
            return Ok(());
        }
        let mut timer =
            tokio::time::interval_at(tokio::time::Instant::now() + poll_duration, poll_duration);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut clock = tokio::time::interval(Duration::from_secs(1));
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let request = source.snapshot();
            tokio::pin!(request);
            let snapshot = loop {
                tokio::select! {
                    result = &mut request => break result,
                    _ = clock.tick() => store.tick_observations(now(), timing)?,
                }
            };
            match snapshot {
                Ok(snapshot) => store.record_observations(&snapshot.lanes, now())?,
                Err(error) => {
                    store.record_observation_failure(now(), timing)?;
                    if matches!(error, Error::Version(_)) {
                        return Err(error);
                    }
                }
            }
            loop {
                tokio::select! {
                    _ = next.changed() => break,
                    _ = timer.tick() => break,
                    _ = clock.tick() => store.tick_observations(now(), timing)?,
                }
            }
        }
    };
    tokio::select! {
        result = refresh => result,
        () = events => Ok(()),
    }
}

async fn watch_events(source: &impl Source, notify: tokio::sync::watch::Sender<u64>) {
    let mut delay = 1u64;
    let mut progress = StreamProgress::default();
    loop {
        let connection = source.events().await;
        notify.send_modify(|value| *value = value.wrapping_add(1));
        match connection {
            Ok(Some(mut events)) => {
                let connected_at = tokio::time::Instant::now();
                while let Some(Ok(event)) = events.next().await {
                    delay = 1;
                    progress.receive(event);
                    notify.send_modify(|value| *value = value.wrapping_add(1));
                }
                if connected_at.elapsed() >= Duration::from_secs(30) {
                    delay = 1;
                }
            }
            Ok(None) => std::future::pending::<()>().await,
            Err(_) => (),
        }
        let mut jitter = [0u8];
        let _ = getrandom::fill(&mut jitter);
        tokio::time::sleep(Duration::from_millis(
            (delay * 1000 + u64::from(jitter[0])).min(30_000),
        ))
        .await;
        delay = (delay * 2).min(30);
    }
}

#[cfg(test)]
mod tests;
