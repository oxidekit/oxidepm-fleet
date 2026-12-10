use std::fs::{self, Permissions};
use std::io::Write;
use std::num::NonZeroU64;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use axum::{
    extract::{
        ws::{Message, WebSocketUpgrade},
        State,
    },
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
    Router,
};
use fleet_store::StoreSettings;
use fleet_types::AuditKind;
use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, Semaphore};

use super::*;

fn document() -> Value {
    let examples: Value = serde_json::from_str(include_str!(
        "../../../contract/fixtures/lanes-document.json"
    ))
    .unwrap();
    examples["valid"][1].clone()
}

fn open_store(root: &Path) -> Store {
    fs::set_permissions(root, Permissions::from_mode(0o700)).unwrap();
    Store::open(root, StoreSettings::default()).unwrap()
}

fn key(root: &Path, mode: u32) -> PathBuf {
    let path = root.join("view.key");
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&path)
        .unwrap();
    file.write_all(b"synthetic-key\n").unwrap();
    path
}

#[test]
fn unknown_contract_version_is_refused_with_the_clear_message() {
    let mut value = document();
    value["schema"] = json!(12);
    let error = Snapshot::from_http(&serde_json::to_vec(&value).unwrap()).unwrap_err();
    assert_eq!(
        error.to_string(),
        "unsupported view contract version 12 (this build knows: 1)"
    );
}

#[test]
fn http_and_cli_decode_their_own_wire_shapes() {
    let doc = document();
    let raw = serde_json::to_vec(&doc).unwrap();
    let cli =
        serde_json::to_vec(&json!({"exit_code":0,"result":doc,"stdout":"","stderr":""})).unwrap();
    assert!(Snapshot::from_http(&cli).is_err());
    assert!(Snapshot::from_cli(&raw).is_err());
    assert_eq!(
        Snapshot::from_http(&raw).unwrap().lanes,
        Snapshot::from_cli(&cli).unwrap().lanes
    );
}

#[tokio::test]
async fn fixture_source_reads_a_bounded_document_and_event_stream() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = dir.path().join("snapshot.json");
    let frames = dir.path().join("events.jsonl");
    fs::write(&snapshot, serde_json::to_vec(&document()).unwrap()).unwrap();
    fs::write(&frames, b"{\"type\":\"lagged\",\"missed\":2}\n").unwrap();
    let source = FixtureSource::new(snapshot.clone(), Some(frames));
    assert_eq!(source.snapshot().await.unwrap().lanes[0].name, "build");
    let mut events = source.events().await.unwrap().unwrap();
    assert!(matches!(
        events.next().await,
        Some(Ok(Event::Lagged { missed: 2 }))
    ));
    fs::OpenOptions::new()
        .write(true)
        .open(snapshot)
        .unwrap()
        .set_len(MAX_BODY as u64 + 1)
        .unwrap();
    assert!(matches!(source.snapshot().await, Err(Error::TooLarge)));
}

#[test]
fn live_reads_refuse_before_opening_a_key_or_starting_a_command() {
    assert!(matches!(
        HttpSource::live("http://127.0.0.1:9", Path::new("/unused")),
        Err(Error::LiveDisabled)
    ));
    assert!(matches!(CliSource::live(), Err(Error::LiveDisabled)));
}

#[test]
fn non_loopback_base_url_is_refused() {
    for url in [
        "http://localhost",
        "http://127.1",
        "http://0x7f000001",
        "http://127.0.0.2",
        "http://[::1]",
        "https://127.0.0.1",
        "http://127.0.0.1:8/path",
        "http://127.0.0.1@fixture.invalid",
    ] {
        assert!(
            matches!(
                HttpSource::live(url, Path::new("/unused")),
                Err(Error::Endpoint)
            ),
            "{url}"
        );
    }
}

#[test]
fn key_file_with_open_permissions_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let file = key(dir.path(), 0o600);
    fs::set_permissions(&file, Permissions::from_mode(0o640)).unwrap();
    assert!(matches!(
        HttpSource::fixture("http://127.0.0.1:9", &file),
        Err(Error::Key)
    ));
    fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
    let link = dir.path().join("alias");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(matches!(
        HttpSource::fixture("http://127.0.0.1:9", &link),
        Err(Error::Key)
    ));
}

#[tokio::test]
async fn cli_source_runs_only_the_lane_document_command() {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("fixture-oxidepm");
    let mut fake = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&executable)
        .unwrap();
    write!(
        fake,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$HOME/argv\"\ncat \"$HOME/reply\"\n"
    )
    .unwrap();
    drop(fake);
    let reply = json!({"exit_code":0,"result":document()});
    fs::write(dir.path().join("reply"), reply.to_string()).unwrap();
    let cli = CliSource::fixture(executable, dir.path().into(), dir.path().join("oxidepm"));
    assert_eq!(cli.snapshot().await.unwrap().lanes[0].name, "build");
    assert_eq!(
        fs::read_to_string(dir.path().join("argv")).unwrap(),
        "web\nlanes\n--json\n"
    );
}

#[test]
fn daemon_down_marks_stale_and_recovery_is_audited_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open_store(dir.path());
    let timing = ObservationTiming::for_poll(NonZeroU64::new(30).unwrap());
    let mut snapshot = Snapshot::from_http(&serde_json::to_vec(&document()).unwrap()).unwrap();
    store.record_observations(&snapshot.lanes, 100).unwrap();
    store.record_observation_failure(101, timing).unwrap();
    assert!(!store.observations(120, timing).unwrap()[0].stale);
    store.tick_observations(121, timing).unwrap();
    store.record_observation_failure(135, timing).unwrap();
    let old = &store.observations(135, timing).unwrap()[0];
    assert!(old.stale);
    assert_eq!(old.age_secs, 35);
    assert_eq!(old.lane, snapshot.lanes[0]);
    snapshot.lanes[0].stale_since = Some("2026-01-01T01:00:00Z".into());
    store.record_observations(&snapshot.lanes, 140).unwrap();
    let old = &store.observations(140, timing).unwrap()[0];
    assert!(old.stale);
    assert_eq!(old.observed_at, 100);
    snapshot.lanes[0].stale_since = None;
    store.record_observations(&snapshot.lanes, 141).unwrap();
    assert!(!store.observations(141, timing).unwrap()[0].stale);
    assert!(store.observations(231, timing).unwrap()[0].stale);
    assert_eq!(
        store
            .audit_entries(10)
            .unwrap()
            .into_iter()
            .map(|entry| entry.kind)
            .collect::<Vec<_>>(),
        [AuditKind::ObservationStale, AuditKind::ObservationRecovered]
    );
    assert_eq!(store.verify_chain().unwrap(), 2);
}

#[test]
fn stream_tracks_gaps_backwards_sequences_and_explicit_losses() {
    let mut progress = StreamProgress::default();
    for frame in [
        Event::Event {
            seq: 5,
            dropped_before: 0,
        },
        Event::Event {
            seq: 7,
            dropped_before: 2,
        },
        Event::Lagged { missed: 3 },
        Event::Event {
            seq: 1,
            dropped_before: 0,
        },
    ] {
        progress.receive(frame);
    }
    assert_eq!(progress.discontinuities, 2);
    assert_eq!(progress.daemon_drops, 2);
    assert_eq!(progress.client_lag, 3);
}

#[derive(Clone)]
struct Fake {
    requests: mpsc::UnboundedSender<usize>,
    calls: Arc<AtomicUsize>,
    subscribed: Arc<AtomicUsize>,
    permit: Arc<Semaphore>,
    frames: broadcast::Sender<&'static str>,
    pong: mpsc::UnboundedSender<()>,
}

async fn snapshot(State(fake): State<Fake>, headers: HeaderMap) -> impl IntoResponse {
    assert_eq!(headers["x-api-key"], "synthetic-key");
    assert!(fake.subscribed.load(Ordering::Acquire) > 0);
    let call = fake.calls.fetch_add(1, Ordering::Relaxed);
    fake.requests.send(call).unwrap();
    if call == 0 {
        fake.permit.acquire().await.unwrap().forget();
    }
    (StatusCode::OK, axum::Json(document()))
}

async fn websocket(
    State(fake): State<Fake>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> impl IntoResponse {
    assert_eq!(
        headers["sec-websocket-protocol"],
        "oxidepm.v1, oxidepm-key.synthetic-key"
    );
    upgrade
        .protocols([PROTOCOL])
        .on_upgrade(move |mut socket| async move {
            let mut frames = fake.frames.subscribe();
            fake.subscribed.fetch_add(1, Ordering::Release);
            if socket
                .send(Message::Text(
                    r#"{"type":"hello","protocol":"oxidepm.v1"}"#.into(),
                ))
                .await
                .is_err()
            {
                return;
            }
            loop {
                tokio::select! {
                    event = frames.recv() => {
                        let Ok(text) = event else { break };
                        let message = if text.is_empty() { Message::Ping(Vec::new().into()) }
                            else { Message::Text(text.into()) };
                        if socket.send(message).await.is_err() { break; }
                    }
                    incoming = socket.recv() => match incoming {
                        Some(Ok(Message::Pong(_))) => { let _ = fake.pong.send(()); },
                        Some(Ok(_)) => (),
                        _ => break,
                    }
                }
            }
        })
}

#[tokio::test]
async fn websocket_resyncs_and_coalesces_events_during_an_in_flight_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open_store(dir.path());
    let key = key(dir.path(), 0o600);
    let (requests, mut calls) = mpsc::unbounded_channel();
    let (pong, mut pongs) = mpsc::unbounded_channel();
    let fake = Fake {
        requests,
        pong,
        calls: Arc::new(AtomicUsize::new(0)),
        subscribed: Arc::new(AtomicUsize::new(0)),
        permit: Arc::new(Semaphore::new(0)),
        frames: broadcast::channel(16).0,
    };
    let routes = Router::new()
        .route("/api/lanes", get(snapshot))
        .route("/ws", get(websocket))
        .with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        axum::serve(listener, routes)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    let client = HttpSource::fixture(&url, &key).unwrap();
    let poll = NonZeroU64::new(30).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::select! {
            result = follow(&client, &mut store, || 75, poll, ObservationTiming::for_poll(poll)) => {
                panic!("observer stopped: {result:?}");
            }
            () = async {
                assert_eq!(calls.recv().await, Some(0));
                for text in [r#"{"type":"event","seq":1}"#, r#"{"type":"event","seq":3,"dropped_before":1}"#,
                    r#"{"type":"lagged","missed":2}"#, r#"{"type":"event","seq":0}"#, ""] {
                    fake.frames.send(text).unwrap();
                }
                assert_eq!(pongs.recv().await, Some(()));
                fake.permit.add_permits(1);
                assert_eq!(calls.recv().await, Some(1));
                for (index, text) in [
                    r#"{"type":"event","seq":9}"#, r#"{"type":"lagged","missed":1}"#,
                    r#"{"type":"event","seq":2}"#,
                ].into_iter().enumerate() {
                    assert!(tokio::time::timeout(Duration::from_millis(100), calls.recv()).await.is_err());
                    fake.frames.send(text).unwrap();
                    assert_eq!(calls.recv().await, Some(index + 2));
                }
                fake.frames.send("close").unwrap();
                assert_eq!(calls.recv().await, Some(5));
                assert_eq!(fake.subscribed.load(Ordering::Acquire), 2);
            } => (),
        }
    }).await;
    let _ = stop.send(());
    server.await.unwrap();
    result.unwrap();
}

#[tokio::test(start_paused = true)]
async fn quiet_stream_refreshes_on_the_timer() {
    struct Quiet(AtomicUsize);
    impl Source for Quiet {
        async fn snapshot(&self) -> Result<Snapshot> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Snapshot::from_http(&serde_json::to_vec(&document()).unwrap())
        }
        async fn events(&self) -> Result<Option<Events>> {
            Ok(Some(Box::pin(stream::pending())))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut store = open_store(dir.path());
    let source = Quiet(AtomicUsize::new(0));
    let poll = NonZeroU64::new(30).unwrap();
    assert!(tokio::time::timeout(
        Duration::from_secs(75),
        follow(
            &source,
            &mut store,
            || 10,
            poll,
            ObservationTiming::for_poll(poll)
        )
    )
    .await
    .is_err());
    assert_eq!(source.0.load(Ordering::Relaxed), 3);
}

/// Shared RFC 3339 inputs with the instant each names, or null when refused.
fn timestamp_cases() -> Vec<(String, Option<(i64, u32)>)> {
    let rows: serde_json::Value = serde_json::from_str(include_str!(
        "../../fleet-types/tests/fixtures/rfc3339.json"
    ))
    .unwrap();
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row["input"].as_str().unwrap().to_owned(),
                serde_json::from_value(row["instant"].clone()).unwrap(),
            )
        })
        .collect()
}

#[test]
fn every_snapshot_timestamp_field_accepts_the_same_rfc3339_forms() {
    for (input, instant) in timestamp_cases() {
        for field in ["generated_at", "hold_until", "stale_since", "last_commit"] {
            let mut value = document();
            match field {
                "generated_at" => value[field] = json!(input),
                "last_commit" => {
                    value["lanes"][0][field] =
                        json!({"hash": "abc", "subject": "work", "at": input});
                }
                _ => value["lanes"][0][field] = json!(input),
            }
            let read = Snapshot::from_http(&serde_json::to_vec(&value).unwrap());
            assert_eq!(read.is_ok(), instant.is_some(), "{field} {input:?}");
        }
    }
}
