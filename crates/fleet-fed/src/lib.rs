include!("../../../platform.rs");

pub mod bundle;
pub mod collector;
pub mod export;
pub mod handoff;
pub mod registry;
pub mod sign;

use std::io::{self, Read};

use fleet_store::private::PrivateDir;
use serde::{de::DeserializeOwned, Serialize};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("could not access Fleet federation state")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Store(#[from] fleet_store::StoreError),
    #[error("invalid Fleet host inventory")]
    Inventory,
    #[error("peer is absent from the Fleet host inventory")]
    UnknownPeer,
    #[error("could not generate Fleet signing material")]
    Random,
    #[error("invalid Fleet signing key")]
    Key,
    #[error("Fleet signature verification failed")]
    Signature,
    #[error("invalid or oversized Fleet federation record")]
    Record,
    #[error("Fleet record names a different host")]
    Host,
    #[error("Fleet record is outside its validity window")]
    Time,
    #[error("no Fleet status snapshot has been prepared")]
    MissingExport,
    #[error("hand-off exceeds the permitted scope")]
    Scope,
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn read_optional(
    home: &PrivateDir,
    file: &str,
    limit: usize,
) -> Result<Option<Vec<u8>>> {
    let file = match home.open_file(file) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(Error::Record);
    }
    Ok(Some(bytes))
}

pub(crate) fn decode<T: DeserializeOwned>(bytes: &[u8], limit: usize) -> Result<T> {
    if bytes.len() > limit {
        return Err(Error::Record);
    }
    serde_json::from_slice(bytes).map_err(|_| Error::Record)
}

pub(crate) fn encode(value: &impl Serialize, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value).map_err(|_| Error::Record)?;
    bytes.push(b'\n');
    if bytes.len() > limit {
        return Err(Error::Record);
    }
    Ok(bytes)
}
