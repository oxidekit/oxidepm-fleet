use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::num::NonZeroU64;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use fleet_store::private::PrivateDir;
use fleet_types::{Activity, Bounded, Heartbeat, Label, Version};
use serde::{Deserialize, Serialize};

use super::{read_json, replace_json, PresenceError, Rejection, FILE_LIMIT, MAX_FUTURE_SECS};

pub const AUTOMATED_INTERVAL_SECS: u64 = 15;
const AUTOMATED_EXPIRY_SECS: u64 = 60;
const HUMAN_EXPIRY_SECS: u64 = 900;
const PARTICIPANT_LIMIT: usize = 256;
const REGISTRY_LIMIT: usize = 131_072;
const RECEIVER_LIMIT: usize = PARTICIPANT_LIMIT * FILE_LIMIT + FILE_LIMIT;
const STATE_FILE: &str = ".receiver.json";
const REGISTRY_FILE: &str = "participants.json";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParticipantId {
    pub host: Label,
    pub lane: Label,
    pub participant: Label,
}

impl ParticipantId {
    pub fn filename(&self) -> String {
        format!("{}~{}~{}.json", self.host, self.lane, self.participant)
    }

    fn from_beat(beat: &Heartbeat) -> Self {
        Self {
            host: beat.host.clone(),
            lane: beat.lane.clone(),
            participant: beat.participant.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cadence {
    Automated,
    Human,
}

impl Cadence {
    fn expiry(self) -> u64 {
        match self {
            Self::Automated => AUTOMATED_EXPIRY_SECS,
            Self::Human => HUMAN_EXPIRY_SECS,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Participant {
    pub id: ParticipantId,
    pub cadence: Cadence,
    pub account: Option<Label>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryFile {
    schema: Version,
    participants: Bounded<Participant, PARTICIPANT_LIMIT>,
}

pub struct Registry(BTreeMap<ParticipantId, Participant>);

impl Registry {
    pub fn new(participants: Vec<Participant>) -> Result<Self, PresenceError> {
        if participants.len() > PARTICIPANT_LIMIT {
            return Err(PresenceError::Registry);
        }
        let mut rows = BTreeMap::new();
        for participant in participants {
            if rows.insert(participant.id.clone(), participant).is_some() {
                return Err(PresenceError::Registry);
            }
        }
        Ok(Self(rows))
    }

    pub fn load(root: &Path) -> Result<Self, PresenceError> {
        let directory = PrivateDir::open(root)?;
        let RegistryFile {
            schema: Version,
            participants,
        } = read_json(&directory, REGISTRY_FILE, REGISTRY_LIMIT)
            .map_err(|_| PresenceError::Registry)?;
        Self::new(participants.to_vec())
    }
}

#[derive(Clone, Debug)]
pub struct BeatInput {
    pub id: ParticipantId,
    pub state: Activity,
    pub model: Option<Label>,
    pub workflow: Option<Label>,
    pub workflow_started_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PresenceRow {
    pub id: ParticipantId,
    pub state: Activity,
    pub stale: bool,
    pub age_secs: Option<u64>,
    pub beat_at: Option<u64>,
    pub fresh_until: Option<u64>,
    pub workflow_started_at: Option<u64>,
    pub model: Option<Label>,
    pub workflow: Option<Label>,
    pub workflow_age_secs: Option<u64>,
    pub account: Option<Label>,
}

#[derive(Debug, Serialize)]
pub struct Snapshot {
    pub rows: Vec<PresenceRow>,
    pub observed_through: u64,
    pub rejections: BTreeMap<Rejection, usize>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    beat: Heartbeat,
    seen_at: u64,
    available: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReceiverState {
    schema: Version,
    observed_through: u64,
    observations: Bounded<Observation, PARTICIPANT_LIMIT>,
}

pub struct Presence {
    directory: PrivateDir,
    registry: Registry,
}

impl Presence {
    pub fn open(root: &Path, registry: Registry) -> Result<Self, PresenceError> {
        let home = PrivateDir::create(root)?;
        Ok(Self {
            directory: PrivateDir::create(&home.path().join("presence"))?,
            registry,
        })
    }

    pub fn beat(&self, input: BeatInput, at: u64) -> Result<u64, PresenceError> {
        if !self.registry.0.contains_key(&input.id) {
            return Err(PresenceError::Unregistered);
        }
        let _lock = self.directory.lock(".presence.lock")?;
        let name = input.id.filename();
        let mut previous_seq = 0;
        let mut previous_at = 0;
        let state = self.load_state()?;
        if let Some(previous) = state
            .observations
            .iter()
            .find(|row| ParticipantId::from_beat(&row.beat) == input.id)
        {
            previous_seq = previous.beat.seq.get();
            previous_at = previous.beat.at;
        }
        match read_json::<Heartbeat>(&self.directory, &name, FILE_LIMIT) {
            Ok(previous)
                if ParticipantId::from_beat(&previous) == input.id && valid_workflow(&previous) =>
            {
                if previous.seq.get() >= previous_seq {
                    previous_seq = previous.seq.get();
                    previous_at = previous_at.max(previous.at);
                }
            }
            Err(Rejection::Missing | Rejection::Malformed) => (),
            _ => return Err(PresenceError::Heartbeat),
        }
        let seq = previous_seq
            .checked_add(1)
            .and_then(NonZeroU64::new)
            .ok_or(PresenceError::Heartbeat)?;
        let beat = Heartbeat {
            schema: Version,
            host: input.id.host,
            lane: input.id.lane,
            participant: input.id.participant,
            state: input.state,
            model: input.model,
            workflow: input.workflow,
            workflow_started_at: input.workflow_started_at,
            seq,
            at: previous_at.max(at),
        };
        if !valid_workflow(&beat) || beat.at > at.saturating_add(MAX_FUTURE_SECS) {
            return Err(PresenceError::Heartbeat);
        }
        replace_json(&self.directory, &name, &beat, FILE_LIMIT)?;
        Ok(seq.get())
    }

    pub fn observe(&self, now: u64) -> Result<Snapshot, PresenceError> {
        let _lock = self.directory.lock(".presence.lock")?;
        let state = self.load_state()?;
        let observed_through = now.max(state.observed_through);
        let mut known = BTreeMap::new();
        for observation in state.observations.iter() {
            let id = ParticipantId::from_beat(&observation.beat);
            if self.registry.0.contains_key(&id) && known.insert(id, observation.clone()).is_some()
            {
                return Err(PresenceError::State);
            }
        }
        let mut seen = BTreeSet::new();
        let mut rejections = BTreeMap::new();
        for file in fs::read_dir(self.directory.path())? {
            let file = match file {
                Ok(file) => file,
                Err(_) => {
                    *rejections.entry(Rejection::UnsafeFile).or_default() += 1;
                    continue;
                }
            };
            let filename = file.file_name();
            if filename == STATE_FILE || !filename.as_bytes().ends_with(b".json") {
                continue;
            }
            let result = filename
                .to_str()
                .ok_or(Rejection::NameMismatch)
                .and_then(|name| self.observe_file(name, now, observed_through, &mut known));
            match result {
                Ok(id) => {
                    seen.insert(id);
                }
                Err(reason) => *rejections.entry(reason).or_default() += 1,
            }
        }
        for (id, observation) in &mut known {
            if !seen.contains(id) {
                observation.available = false;
            }
        }
        let rows = self
            .registry
            .0
            .values()
            .map(|participant| row(participant, known.get(&participant.id), observed_through))
            .collect();
        let state = ReceiverState {
            schema: Version,
            observed_through,
            observations: Bounded::new(known.into_values().collect())
                .map_err(|_| PresenceError::State)?,
        };
        replace_json(&self.directory, STATE_FILE, &state, RECEIVER_LIMIT)?;
        Ok(Snapshot {
            rows,
            rejections,
            observed_through,
        })
    }

    fn observe_file(
        &self,
        name: &str,
        now: u64,
        observed_through: u64,
        known: &mut BTreeMap<ParticipantId, Observation>,
    ) -> Result<ParticipantId, Rejection> {
        let beat: Heartbeat = read_json(&self.directory, name, FILE_LIMIT)?;
        let id = ParticipantId::from_beat(&beat);
        if name != id.filename() {
            return Err(Rejection::NameMismatch);
        }
        if !self.registry.0.contains_key(&id) {
            return Err(Rejection::Unregistered);
        }
        if beat.at > now.saturating_add(MAX_FUTURE_SECS) {
            return Err(Rejection::Future);
        }
        if !valid_workflow(&beat) {
            return Err(Rejection::Malformed);
        }
        if let Some(previous) = known.get(&id) {
            if previous.beat == beat {
                return Ok(id);
            }
            if previous.beat.seq >= beat.seq || previous.beat.at > beat.at {
                return Err(Rejection::Replay);
            }
        }
        known.insert(
            id.clone(),
            Observation {
                beat,
                seen_at: observed_through,
                available: true,
            },
        );
        Ok(id)
    }

    fn load_state(&self) -> Result<ReceiverState, PresenceError> {
        match read_json::<ReceiverState>(&self.directory, STATE_FILE, RECEIVER_LIMIT) {
            Ok(state) => {
                if state.observations.iter().any(|observation| {
                    observation.seen_at > state.observed_through
                        || observation.beat.at > observation.seen_at.saturating_add(MAX_FUTURE_SECS)
                        || !valid_workflow(&observation.beat)
                }) {
                    return Err(PresenceError::State);
                }
                Ok(state)
            }
            Err(Rejection::Missing) => Ok(ReceiverState {
                schema: Version,
                observed_through: 0,
                observations: Bounded::new(Vec::new()).expect("empty observations fit"),
            }),
            Err(_) => Err(PresenceError::State),
        }
    }
}

fn row(participant: &Participant, previous: Option<&Observation>, now: u64) -> PresenceRow {
    let beat_at = previous.map(|value| value.beat.at.min(value.seen_at));
    let age = beat_at.map(|at| now.saturating_sub(at));
    let current = previous.filter(|value| {
        value.available && age.is_some_and(|age| age < participant.cadence.expiry())
    });
    PresenceRow {
        id: participant.id.clone(),
        state: current.map_or(Activity::Unknown, |value| value.beat.state),
        stale: current.is_none(),
        age_secs: age,
        beat_at,
        fresh_until: current
            .and(beat_at)
            .map(|at| at.saturating_add(participant.cadence.expiry())),
        workflow_started_at: current.and_then(|value| value.beat.workflow_started_at),
        model: current.and_then(|value| value.beat.model.clone()),
        workflow: current.and_then(|value| value.beat.workflow.clone()),
        workflow_age_secs: current.and_then(|value| {
            value
                .beat
                .workflow_started_at
                .map(|at| now.saturating_sub(at))
        }),
        account: participant.account.clone(),
    }
}

fn valid_workflow(beat: &Heartbeat) -> bool {
    beat.workflow_started_at
        .is_none_or(|started| beat.workflow.is_some() && started <= beat.at)
}
