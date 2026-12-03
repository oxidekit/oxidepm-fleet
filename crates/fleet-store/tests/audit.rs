use std::fs;
use std::num::NonZeroU32;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::sync::Barrier;

use fleet_store::{Store, StoreError, StoreSettings};
use fleet_types::{AuditData, AuditKind, Label};
use rusqlite::Connection;

const DATABASE: &str = "fleet.sqlite3";

fn fixture_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn append(store: &mut Store, at: u64) {
    store
        .append_audit(
            at,
            Label::new("operator").unwrap(),
            AuditKind::Recorded,
            Label::new("work").unwrap(),
            AuditData::None,
        )
        .unwrap();
}

fn open(root: &Path) -> Store {
    Store::open(root, StoreSettings::default()).unwrap()
}

#[test]
fn creates_private_database_and_sidecars() {
    let parent = fixture_dir();
    let root = parent.path().join("state");
    let mut store = open(&root);
    append(&mut store, 10);
    assert_eq!(
        fs::metadata(&root).unwrap().permissions().mode() & 0o7777,
        0o700
    );
    for file in [DATABASE, "fleet.sqlite3-wal", "fleet.sqlite3-shm"] {
        assert_eq!(
            fs::metadata(root.join(file)).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }
    let sqlite = Connection::open(root.join(DATABASE)).unwrap();
    assert_eq!(
        sqlite
            .query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
}

#[test]
fn rejects_unsafe_state_files_and_directories() {
    let root = fixture_dir();
    let link = root.path().join("link");
    symlink(root.path(), &link).unwrap();
    assert!(Store::open(&link, StoreSettings::default()).is_err());

    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o770)).unwrap();
    assert!(Store::open(root.path(), StoreSettings::default()).is_err());
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();

    let db = root.path().join(DATABASE);
    symlink(root.path().join("elsewhere"), &db).unwrap();
    assert!(Store::open(root.path(), StoreSettings::default()).is_err());
    fs::remove_file(&db).unwrap();

    drop(open(root.path()));
    let wal = root.path().join("fleet.sqlite3-wal");
    fs::create_dir(&wal).unwrap();
    assert!(Store::open(root.path(), StoreSettings::default()).is_err());
    fs::remove_dir(&wal).unwrap();
    fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Store::open(root.path(), StoreSettings::default()).is_err());
}

#[test]
fn rejects_private_state_below_an_unprotected_writable_parent() {
    let parent = fixture_dir();
    let root = parent.path().join("state");
    drop(open(&root));
    fs::set_permissions(parent.path(), fs::Permissions::from_mode(0o777)).unwrap();
    assert!(Store::open(&root, StoreSettings::default()).is_err());
}

#[test]
fn migrates_existing_state_and_refuses_a_newer_version() {
    let root = fixture_dir();
    let mut store = open(root.path());
    append(&mut store, 3);
    drop(store);
    let mut store = open(root.path());
    assert_eq!(store.verify_chain().unwrap(), 1);
    drop(store);

    let sqlite = Connection::open(root.path().join(DATABASE)).unwrap();
    sqlite.pragma_update(None, "user_version", 100).unwrap();
    drop(sqlite);
    assert!(matches!(
        Store::open(root.path(), StoreSettings::default()),
        Err(StoreError::NewerSchema { .. })
    ));
}

#[test]
fn a_failed_migration_leaves_the_schema_unchanged() {
    let root = fixture_dir();
    let path = root.path().join(DATABASE);
    let sqlite = Connection::open(&path).unwrap();
    sqlite
        .execute_batch(
            "CREATE TABLE existing (value INTEGER);
         CREATE TRIGGER audit_no_update BEFORE UPDATE ON existing
         BEGIN SELECT RAISE(ABORT, 'read only'); END;",
        )
        .unwrap();
    drop(sqlite);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    assert!(Store::open(root.path(), StoreSettings::default()).is_err());
    let sqlite = Connection::open(path).unwrap();
    assert_eq!(
        sqlite
            .query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        sqlite
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name IN ('audit', 'audit_state')",
                [],
                |row| row.get::<_, u32>(0)
            )
            .unwrap(),
        0
    );
}

#[test]
fn audit_disallows_updates_deletes_and_replacements() {
    let root = fixture_dir();
    let mut store = open(root.path());
    append(&mut store, 10);
    let sqlite = Connection::open(root.path().join(DATABASE)).unwrap();
    let statements = [
        "UPDATE audit SET at = 2 WHERE seq = 1",
        "DELETE FROM audit WHERE seq = 1",
        "INSERT OR REPLACE INTO audit SELECT * FROM audit WHERE seq = 1",
    ];
    for sql in statements {
        assert!(sqlite.execute(sql, []).is_err());
    }
    assert_eq!(store.verify_chain().unwrap(), 1);
}

#[test]
fn altered_audit_copy_does_not_verify() {
    let root = fixture_dir();
    let mut store = open(root.path());
    append(&mut store, 10);
    append(&mut store, 11);
    drop(store);

    let copy = fixture_dir();
    fs::copy(root.path().join(DATABASE), copy.path().join(DATABASE)).unwrap();
    let sqlite = Connection::open(copy.path().join(DATABASE)).unwrap();
    sqlite
        .execute_batch("DROP TRIGGER audit_no_update; UPDATE audit SET at = 12 WHERE seq = 2;")
        .unwrap();
    drop(sqlite);
    assert!(matches!(
        open(copy.path()).verify_chain(),
        Err(StoreError::BadAudit { seq: 2 })
    ));
    assert_eq!(open(root.path()).verify_chain().unwrap(), 2);
}

#[test]
fn compaction_is_explicit_and_can_remove_the_entire_prefix() {
    let root = fixture_dir();
    let mut store = open(root.path());
    append(&mut store, 10);
    append(&mut store, 20);
    append(&mut store, 90_000);
    assert_eq!(store.compact(100_000).unwrap(), 0);
    drop(store);

    let settings = StoreSettings {
        audit_keep_days: NonZeroU32::new(1),
    };
    let mut store = Store::open(root.path(), settings).unwrap();
    assert_eq!(store.audit_entries(10).unwrap().len(), 3);
    assert_eq!(store.compact(100_000).unwrap(), 2);
    drop(store);

    let mut store = Store::open(root.path(), settings).unwrap();
    assert_eq!(store.verify_chain().unwrap(), 3);
    let rows = store.audit_entries(10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].seq, 3);
    assert_eq!(store.compact(200_000).unwrap(), 1);
    assert_eq!(store.verify_chain().unwrap(), 3);
    append(&mut store, 200_000);
    assert_eq!(store.verify_chain().unwrap(), 4);
    assert_eq!(store.audit_entries(10).unwrap()[0].seq, 4);
}

#[test]
fn concurrent_connections_append_one_ordered_chain() {
    let root = fixture_dir();
    let mut observer = open(root.path());
    let barrier = Barrier::new(4);
    std::thread::scope(|scope| {
        for participant in 0..4 {
            let barrier = &barrier;
            let root = root.path();
            scope.spawn(move || {
                barrier.wait();
                let mut store = open(root);
                for item in 0..8 {
                    append(&mut store, participant * 8 + item);
                }
            });
        }
    });
    assert_eq!(observer.verify_chain().unwrap(), 32);
    let rows = observer.audit_entries(40).unwrap();
    assert_eq!(
        rows.iter().map(|row| row.seq).collect::<Vec<_>>(),
        (1..=32).collect::<Vec<_>>()
    );
}
