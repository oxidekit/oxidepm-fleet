mod read;

pub use read::{
    clean_reason, core_holds, guard_holds, target, timestamp, HoldError, HoldTarget, RoutingHolds,
};

use fleet_types::{Label, MeterWindow};

use crate::{
    presence::{MeterReader, MeterState},
    router::{Meter, MeterSource},
};

impl MeterSource for MeterReader {
    fn meter(&self, account: &Label, window: MeterWindow, now: u64) -> Meter {
        let reading = self.reading(account, window, now);
        match (reading.state, reading.used_pct) {
            (MeterState::Stale, used) => Meter::Stale(used),
            (MeterState::Fresh, Some(used)) => Meter::Fresh(used),
            _ => Meter::Unknown,
        }
    }
}

/// Import a new private process-status fixture. Repeated reads retain the source age.
pub fn refresh_core(
    root: &std::path::Path,
    store: &mut fleet_store::Store,
    now: u64,
) -> Result<(), RefreshError> {
    use fleet_store::{private::PrivateDir, ObservationTiming};
    use fleet_types::HoldFeed;
    use std::io::{self, Read};
    use std::time::UNIX_EPOCH;

    const MAX: u64 = 4 * 1024 * 1024;
    let file = match PrivateDir::open(root)?.open_file("hold-observations.json") {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let observed = file
        .metadata()?
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_err(|_| HoldError::Invalid)?
        .as_secs()
        .min(now);
    if store
        .hold_source_time(HoldFeed::Core)?
        .is_some_and(|last| observed <= last)
    {
        return Ok(());
    }
    let mut bytes = Vec::new();
    file.take(MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX {
        return Err(HoldError::Invalid.into());
    }
    let timing =
        ObservationTiming::for_poll(std::num::NonZeroU64::new(30).expect("positive interval"));
    let rows = core_holds(&bytes, &store.observations(now, timing)?, now)?;
    store.sync_holds(HoldFeed::Core, rows, observed)?;
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum RefreshError {
    #[error("could not read private hold observations")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Invalid(#[from] HoldError),
    #[error(transparent)]
    Store(#[from] fleet_store::StoreError),
}
