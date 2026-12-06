include!("../../../platform.rs");

pub mod alerts;
pub mod approvals;
pub mod areas;
pub mod gate;
pub mod holds;
pub mod mailbox;
pub mod presence;
pub mod report;
pub mod router;
pub mod train;
pub mod watchers;

use std::{env, io, path::PathBuf};

pub fn fleet_home() -> io::Result<PathBuf> {
    if let Some(path) = env::var_os("FLEET_HOME") {
        if path.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Fleet home is empty",
            ));
        }
        return Ok(PathBuf::from(path));
    }
    if let Some(path) = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        return Ok(path.join("oxidepm-fleet"));
    }
    env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(path).join(".local/share/oxidepm-fleet"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Fleet home is unavailable"))
}

pub fn unix_now() -> Result<u64, std::time::SystemTimeError> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs())
}
