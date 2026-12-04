mod heartbeat;
mod identity;
mod meters;
mod registry;

use std::io::{self, Read};

use fleet_store::private::PrivateDir;
use serde::{de::DeserializeOwned, Serialize};

pub use fleet_types::MaskedLabel;
pub use heartbeat::{
    BeatInput, Cadence, Participant, ParticipantId, Presence, PresenceRow, Registry, Snapshot,
    AUTOMATED_INTERVAL_SECS,
};
pub use identity::{check_fixture_identity, IdentityBook, IdentityReport};
pub use meters::{MeterReader, MeterReading, MeterState};
pub use registry::{SessionError, SessionRegistry};

const STATE_LIMIT: usize = 65_536;
const FILE_LIMIT: usize = 4096;
const MAX_FUTURE_SECS: u64 = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rejection {
    Missing,
    UnsafeFile,
    Oversized,
    Malformed,
    NameMismatch,
    Unregistered,
    Future,
    Replay,
}

#[derive(Debug, thiserror::Error)]
pub enum PresenceError {
    #[error("could not access private presence state")]
    Storage(#[from] io::Error),
    #[error("invalid participant registry")]
    Registry,
    #[error("participant is not registered")]
    Unregistered,
    #[error("invalid heartbeat record")]
    Heartbeat,
    #[error("invalid presence state")]
    State,
    #[error("invalid identity data")]
    Identity,
    #[error("could not create the local identity comparison value")]
    Random,
}

fn read_bytes(directory: &PrivateDir, name: &str, cap: usize) -> Result<Vec<u8>, Rejection> {
    let file = directory
        .open_file(name)
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => Rejection::Missing,
            _ => Rejection::UnsafeFile,
        })?;
    if file.metadata().map_err(|_| Rejection::UnsafeFile)?.len() > cap as u64 {
        return Err(Rejection::Oversized);
    }
    let mut bytes = Vec::new();
    file.take((cap + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Rejection::UnsafeFile)?;
    if bytes.len() > cap {
        return Err(Rejection::Oversized);
    }
    Ok(bytes)
}

fn read_json<T: DeserializeOwned>(
    directory: &PrivateDir,
    name: &str,
    cap: usize,
) -> Result<T, Rejection> {
    serde_json::from_slice(&read_bytes(directory, name, cap)?).map_err(|_| Rejection::Malformed)
}

fn replace_json(
    directory: &PrivateDir,
    name: &str,
    value: &impl Serialize,
    cap: usize,
) -> Result<(), PresenceError> {
    let bytes = serde_json::to_vec(value).map_err(|_| PresenceError::State)?;
    if bytes.len() > cap {
        return Err(PresenceError::State);
    }
    directory.replace(name, &bytes)?;
    Ok(())
}
