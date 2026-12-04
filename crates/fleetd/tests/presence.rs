use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::sync::Barrier;

use fleet_types::{Activity, IdentityResult, Label, MeterWindow};
use fleetd::presence::{
    BeatInput, Cadence, IdentityBook, MeterReader, MeterState, Participant, ParticipantId,
    Presence, Registry, Rejection,
};

fn fixture_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn label(value: &str) -> Label {
    Label::new(value).unwrap()
}

fn participant(host: &str, lane: &str, name: &str, cadence: Cadence) -> Participant {
    Participant {
        id: ParticipantId {
            host: label(host),
            lane: label(lane),
            participant: label(name),
        },
        cadence,
        account: Some(label("operator")),
    }
}

fn presence(root: &Path, participants: &[Participant]) -> Presence {
    Presence::open(root, Registry::new(participants.to_vec()).unwrap()).unwrap()
}

fn beat(presence: &Presence, participant: &Participant, at: u64, state: Activity) -> u64 {
    presence
        .beat(
            BeatInput {
                id: participant.id.clone(),
                state,
                model: None,
                workflow: None,
                workflow_started_at: None,
            },
            at,
        )
        .unwrap()
}

fn private_write(path: &Path, data: &[u8]) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap()
        .write_all(data)
        .unwrap();
}

#[test]
fn heartbeat_filenames_are_distinct_and_files_are_private() {
    let root = fixture_dir();
    let first = participant("dev.a", "b", "runner", Cadence::Automated);
    let second = participant("dev", "a.b", "runner", Cadence::Automated);
    let presence = presence(root.path(), &[first.clone(), second.clone()]);
    assert_eq!(beat(&presence, &first, 100, Activity::Busy), 1);
    assert_eq!(beat(&presence, &second, 100, Activity::Idle), 1);
    assert_eq!(beat(&presence, &first, 101, Activity::WaitingInput), 2);

    let dir = root.path().join("presence");
    assert_eq!(
        fs::metadata(&dir).unwrap().permissions().mode() & 0o7777,
        0o700
    );
    let first_file = dir.join(first.id.filename());
    let second_file = dir.join(second.id.filename());
    assert_ne!(first_file, second_file);
    for path in [first_file, second_file] {
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o7777,
            0o600
        );
    }
    let snapshot = presence.observe(110).unwrap();
    assert!(snapshot.rejections.is_empty());
    assert_eq!(snapshot.rows.len(), 2);
}

#[test]
fn replacement_leaves_a_complete_heartbeat_for_open_readers() {
    let root = fixture_dir();
    let operator = participant("local", "build", "runner", Cadence::Automated);
    let presence = presence(root.path(), std::slice::from_ref(&operator));
    beat(&presence, &operator, 100, Activity::Busy);
    let path = root.path().join("presence").join(operator.id.filename());
    let barrier = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            barrier.wait();
            for now in 101..=132 {
                beat(&presence, &operator, now, Activity::Busy);
            }
        });
        barrier.wait();
        for _ in 0..32 {
            let beat: fleet_types::Heartbeat =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(beat.participant, operator.id.participant);
            assert!(beat.seq.get() <= 33);
        }
    });
    assert_eq!(
        serde_json::from_slice::<fleet_types::Heartbeat>(&fs::read(&path).unwrap())
            .unwrap()
            .seq
            .get(),
        33
    );
}

#[test]
fn concurrent_writers_preserve_one_sequence() {
    let root = fixture_dir();
    let operator = participant("local", "build", "runner", Cadence::Automated);
    let observer = presence(root.path(), std::slice::from_ref(&operator));
    let barrier = Barrier::new(8);
    let seq = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    let writer = presence(root.path(), std::slice::from_ref(&operator));
                    beat(&writer, &operator, 100, Activity::Busy)
                })
            })
            .collect();
        let mut seq: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        seq.sort_unstable();
        seq
    });
    assert_eq!(seq, (1..=8).collect::<Vec<_>>());
    assert_eq!(observer.observe(101).unwrap().rows[0].state, Activity::Busy);
}

#[test]
fn repeated_beats_and_reader_restart_do_not_extend_freshness() {
    let root = fixture_dir();
    let operator = participant("local", "build", "runner", Cadence::Automated);
    let first = presence(root.path(), std::slice::from_ref(&operator));
    beat(&first, &operator, 120, Activity::Idle);
    assert_eq!(first.observe(100).unwrap().rows[0].state, Activity::Idle);
    assert!(!first.observe(159).unwrap().rows[0].stale);
    drop(first);
    let second = presence(root.path(), std::slice::from_ref(&operator));
    let row = second.observe(160).unwrap().rows.remove(0);
    assert!(row.stale);
    assert_eq!(row.age_secs, Some(60));
    assert_eq!(row.state, Activity::Unknown);
    let after_rollback = second.observe(140).unwrap().rows.remove(0);
    assert!(after_rollback.stale);
    assert_eq!(after_rollback.age_secs, Some(60));
}

#[test]
fn an_old_file_cannot_revive_a_missing_participant() {
    let root = fixture_dir();
    let operator = participant("local", "build", "runner", Cadence::Automated);
    let presence = presence(root.path(), std::slice::from_ref(&operator));
    beat(&presence, &operator, 100, Activity::Busy);
    assert_eq!(presence.observe(101).unwrap().rows[0].state, Activity::Busy);
    let path = root.path().join("presence").join(operator.id.filename());
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert!(presence.observe(102).unwrap().rows[0].stale);
    private_write(&path, &bytes);
    assert!(presence.observe(103).unwrap().rows[0].stale);
    beat(&presence, &operator, 104, Activity::Idle);
    assert_eq!(presence.observe(105).unwrap().rows[0].state, Activity::Idle);
}

#[test]
fn human_check_ins_have_a_separate_expiry() {
    let root = fixture_dir();
    let automated = participant("local", "build", "runner", Cadence::Automated);
    let human = participant("local", "build", "operator", Cadence::Human);
    let presence = presence(root.path(), &[automated.clone(), human.clone()]);
    beat(&presence, &automated, 10, Activity::Busy);
    beat(&presence, &human, 10, Activity::Idle);
    for (now, human_stale) in [(70, false), (909, false), (910, true)] {
        let snapshot = presence.observe(now).unwrap();
        assert_eq!(snapshot.rows.len(), 2);
        let runner = snapshot
            .rows
            .iter()
            .find(|row| row.id == automated.id)
            .unwrap();
        let operator = snapshot.rows.iter().find(|row| row.id == human.id).unwrap();
        assert!(runner.stale);
        assert_eq!(runner.state, Activity::Unknown);
        assert_eq!(operator.stale, human_stale);
    }
}

#[test]
fn rejects_unsafe_misnamed_unregistered_and_future_files() {
    let root = fixture_dir();
    let operator = participant("local", "build", "runner", Cadence::Automated);
    let presence = presence(root.path(), std::slice::from_ref(&operator));
    beat(&presence, &operator, 401, Activity::Busy);
    assert_eq!(
        presence
            .observe(100)
            .unwrap()
            .rejections
            .get(&Rejection::Future),
        Some(&1)
    );

    let dir = root.path().join("presence");
    let path = dir.join(operator.id.filename());
    let bytes = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    private_write(&dir.join("incorrect.json"), &bytes);
    let unknown = String::from_utf8(bytes)
        .unwrap()
        .replace("runner", "visitor");
    private_write(&dir.join("local~build~visitor.json"), unknown.as_bytes());
    private_write(&dir.join("large.json"), &vec![b' '; 4097]);
    private_write(&dir.join("malformed.json"), b"{invalid");
    private_write(&dir.join("public.json"), b"{}");
    fs::set_permissions(dir.join("public.json"), fs::Permissions::from_mode(0o644)).unwrap();
    symlink(dir.join("public.json"), &path).unwrap();
    let reasons = presence.observe(500).unwrap().rejections;
    for reason in [
        Rejection::NameMismatch,
        Rejection::Unregistered,
        Rejection::Oversized,
        Rejection::Malformed,
        Rejection::UnsafeFile,
    ] {
        assert!(reasons.get(&reason).copied().unwrap_or(0) > 0, "{reason:?}");
    }
}

#[test]
fn compares_identity_without_returning_the_address_or_comparison_value() {
    let root = fixture_dir();
    let account = label("operator");
    let expected = ["name+sample", "example.invalid"].join("@");
    let book = IdentityBook::open(root.path()).unwrap();
    book.enroll(&account, &expected).unwrap();
    let matched = book.check(&account, Some(&expected), 100).unwrap();
    assert_eq!(matched.result, IdentityResult::Match);
    assert_eq!(matched.masked_label.as_str(), "n***@e***.invalid");
    let mismatch = book
        .check(&account, Some("someone@example.invalid"), 101)
        .unwrap();
    assert_eq!(mismatch.result, IdentityResult::Mismatch);
    assert!(mismatch.identity_mismatch);
    assert_eq!(
        book.check(&account, None, 102).unwrap().result,
        IdentityResult::Unknown
    );
    let serialized = serde_json::to_string(&matched).unwrap();
    assert!(!serialized.contains(&expected));
    assert!(!format!("{matched:?}").contains(&expected));
    for entry in fs::read_dir(root.path().join("identity")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            let bytes = fs::read(entry.path()).unwrap();
            assert!(!bytes
                .windows(expected.len())
                .any(|part| part == expected.as_bytes()));
        }
    }
}

#[test]
fn meters_distinguish_unavailable_fresh_and_stale() {
    let root = fixture_dir();
    let mut reader = MeterReader::open(root.path()).unwrap();
    let operator = label("operator");
    reader.refresh(50);
    assert_eq!(
        reader.reading(&operator, MeterWindow::Hours5, 50).state,
        MeterState::Unavailable
    );

    let path = root.path().join("meters.json");
    private_write(&path, br#"{"schema":1,"meters":[{"account":"operator","window":"5h","used_pct":45.0,"observed_at":50,"expires_at":100}]}"#);
    reader.refresh(51);
    assert_eq!(
        reader.reading(&operator, MeterWindow::Hours5, 51).state,
        MeterState::Fresh
    );
    assert_eq!(
        reader.reading(&operator, MeterWindow::Days7, 51).state,
        MeterState::Unavailable
    );
    let stale = reader.reading(&operator, MeterWindow::Hours5, 100);
    assert_eq!(stale.state, MeterState::Stale);
    assert_eq!(stale.age_secs, Some(50));
    assert_eq!(stale.used_pct, Some(45.0));

    fs::write(&path, b"{invalid").unwrap();
    reader.refresh(52);
    let failed = reader.reading(&operator, MeterWindow::Hours5, 52);
    assert_eq!(failed.state, MeterState::Stale);
    assert_eq!(failed.age_secs, Some(2));
    assert_eq!(failed.used_pct, Some(45.0));
}

#[test]
fn private_input_values_stay_out_of_records_output_errors_and_audit() {
    use fleet_store::{Store, StoreSettings};
    use fleet_types::{AuditData, AuditKind};

    let root = fixture_dir();
    let operator = participant("local", "build", "runner", Cadence::Automated);
    let presence = presence(root.path(), std::slice::from_ref(&operator));
    let account = label("operator");
    let email = ["example-user", "example.invalid"].join("@");
    let credential = ["gh", "p_", &"x".repeat(36)].concat();
    let session_id = ["terminal", "session", "fixture", "2e52a8b1"].join("-");
    let identity = IdentityBook::open(root.path()).unwrap();
    identity.enroll(&account, &email).unwrap();
    let report = identity.check(&account, Some(&credential), 100).unwrap();
    assert_eq!(report.result, IdentityResult::Unknown);
    let error = identity.enroll(&account, &credential).unwrap_err();

    beat(&presence, &operator, 100, Activity::Busy);
    let path = root.path().join("presence").join(operator.id.filename());
    let mut invalid: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    invalid["session_id"] = serde_json::Value::String(session_id.clone());
    invalid["model"] = serde_json::Value::String(email.clone());
    fs::remove_file(&path).unwrap();
    private_write(&path, &serde_json::to_vec(&invalid).unwrap());
    let snapshot = presence.observe(101).unwrap();
    assert_eq!(snapshot.rejections.get(&Rejection::Malformed), Some(&1));
    let rejected = presence
        .beat(
            BeatInput {
                id: operator.id.clone(),
                state: Activity::Busy,
                model: None,
                workflow: Some(label("compile")),
                workflow_started_at: Some(500),
            },
            104,
        )
        .unwrap_err();
    fs::remove_file(path).unwrap();

    let mut store = Store::open(root.path(), StoreSettings::default()).unwrap();
    store
        .append_audit(
            104,
            label("fleet"),
            AuditKind::Recorded,
            label("build"),
            AuditData::None,
        )
        .unwrap();
    let rendered = serde_json::to_string(&snapshot).unwrap()
        + &serde_json::to_string(&report).unwrap()
        + &serde_json::to_string(&store.audit_entries(16).unwrap()).unwrap()
        + &format!("{report:?}{error}{error:?}{rejected}{rejected:?}");
    drop(store);
    let mut persisted = Vec::new();
    for directory in [
        root.path().to_path_buf(),
        root.path().join("presence"),
        root.path().join("identity"),
    ] {
        for entry in fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                persisted.push(fs::read(entry.path()).unwrap());
            }
        }
    }
    for private in [&email, &credential, &session_id] {
        assert!(!rendered.contains(private));
        assert!(persisted.iter().all(|bytes| !bytes
            .windows(private.len())
            .any(|part| part == private.as_bytes())));
    }
}
