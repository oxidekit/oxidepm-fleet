include!("../../../platform.rs");

mod audit;
mod gates;
pub use gates::Sampling;
mod handoffs;
pub use handoffs::{HandoffChange, HandoffRecord, HandoffState, StoredHandoff};
mod holds;
pub use holds::RoutingInputs;
mod mailbox;
mod mailbox_limits;
pub use mailbox_limits::{MailboxLimits, ThreadState};
mod observations;
mod sessions;
mod thread_delivery;
mod train;
pub use audit::LaneEvent;
pub use mailbox::{Delivery, DeliveryState, SendMessage, ThreadHistory};
pub use observations::{Observation, ObservationTiming};
pub use thread_delivery::RecordedRelay;
pub use train::StoredProposal;
pub mod private;

use std::io;
use std::num::NonZeroU32;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, TransactionBehavior};

use crate::private::PrivateDir;

const DATABASE: &str = "fleet.sqlite3";
const SIDECARS: [&str; 3] = [
    "fleet.sqlite3-wal",
    "fleet.sqlite3-shm",
    "fleet.sqlite3-journal",
];
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001-audit.sql"),
    include_str!("../migrations/002-mailbox.sql"),
    include_str!("../migrations/003-observations.sql"),
    include_str!("../migrations/004-sessions.sql"),
    include_str!("../migrations/005-holds.sql"),
    include_str!("../migrations/006-mailbox-limits.sql"),
    include_str!("../migrations/007-gates.sql"),
    include_str!("../migrations/008-train.sql"),
    include_str!("../migrations/009-thread-delivery.sql"),
    include_str!("../migrations/010-handoffs.sql"),
];

#[derive(Clone, Copy, Debug, Default)]
pub struct StoreSettings {
    pub audit_keep_days: Option<NonZeroU32>,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("could not access Fleet state")]
    Io(#[from] io::Error),
    #[error("Fleet database operation failed")]
    Database(#[from] rusqlite::Error),
    #[error("unsupported Fleet database version {version}")]
    NewerSchema { version: i64 },
    #[error("Fleet state needs a schema migration")]
    NeedsMigration,
    #[error("database journal mode is unavailable")]
    NoWal,
    #[error("invalid audit record at sequence {seq}")]
    BadAudit { seq: u64 },
    #[error("Fleet record is invalid")]
    InvalidRecord,
    #[error("message unavailable for this recipient")]
    MessageUnavailable,
    #[error("could not create a message identifier")]
    MessageId,
    #[error("sender {0} is over the mailbox rate limit")]
    MailboxRateLimited(fleet_types::Label),
    #[error("gate assessment is unavailable")]
    GateUnavailable,
    #[error("revision already has a different gate assessment")]
    GateConflict,
    #[error("a merged revision is closed")]
    GateClosed,
    #[error("the next check needs a new evidence reference")]
    GateEvidenceUsed,
    #[error("the required checks have not passed")]
    GateChecks,
    #[error("independent checkers must be distinct and differ from the author")]
    GateIndependence,
    #[error("hand-off is unavailable in its current state")]
    HandoffUnavailable,
}

pub type Result<T> = std::result::Result<T, StoreError>;

pub struct Store {
    connection: Connection,
    settings: StoreSettings,
}

impl Store {
    pub fn open_read_only(root: &Path) -> Result<Self> {
        let directory = PrivateDir::open(root)?;
        check_sidecars(&directory)?;
        directory.check_file(DATABASE)?;
        let connection = Connection::open_with_flags(
            directory.path().join(DATABASE),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "trusted_schema", false)?;
        if migration_start(&connection)? != MIGRATIONS.len() {
            return Err(StoreError::NeedsMigration);
        }
        Ok(Self {
            connection,
            settings: StoreSettings::default(),
        })
    }

    pub fn open(root: &Path, settings: StoreSettings) -> Result<Self> {
        let directory = PrivateDir::create(root)?;
        let _lock = directory.lock(".store.lock")?;
        check_sidecars(&directory)?;
        ensure_database(&directory)?;
        let mut connection = Connection::open_with_flags(
            directory.path().join(DATABASE),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA recursive_triggers = ON;
             PRAGMA trusted_schema = OFF;",
        )?;
        migration_start(&connection)?;
        let journal = connection.query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        })?;
        if journal != "wal" {
            return Err(StoreError::NoWal);
        }
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for (index, migration) in MIGRATIONS
            .iter()
            .enumerate()
            .skip(migration_start(&transaction)?)
        {
            transaction.execute_batch(migration)?;
            transaction.pragma_update(None, "user_version", index + 1)?;
        }
        transaction.commit()?;
        directory.check_file(DATABASE)?;
        check_sidecars(&directory)?;
        Ok(Self {
            connection,
            settings,
        })
    }
}

fn migration_start(connection: &Connection) -> Result<usize> {
    let version =
        connection.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))?;
    usize::try_from(version)
        .ok()
        .filter(|value| *value <= MIGRATIONS.len())
        .ok_or(StoreError::NewerSchema { version })
}

fn ensure_database(directory: &PrivateDir) -> io::Result<()> {
    match directory.check_file(DATABASE) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            directory.create_new_file(DATABASE)?;
            Ok(())
        }
        result => result,
    }
}

fn check_sidecars(directory: &PrivateDir) -> io::Result<()> {
    for name in SIDECARS {
        match directory.check_file(name) {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
