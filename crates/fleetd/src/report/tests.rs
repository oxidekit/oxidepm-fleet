use std::fs;
use std::num::NonZeroU32;

use fleet_fed::{export, sign::HostKey};
use fleet_store::StoreSettings;
use fleet_types::{
    AuditData, AuditKind, GateAssessment, GateKey, GateProof, HoldFeed, HoldRecord, Label, Lane,
    RequiredGate, Tier, Verdict,
};
use serde_json::{json as value, Value};

use super::*;

const NOW: u64 = 1_796_475_600;

fn label(value: &str) -> Label {
    value.parse().unwrap()
}

fn write(home: &PrivateDir, file: &str, value: Value) {
    home.replace(file, &serde_json::to_vec(&value).unwrap())
        .unwrap();
}

fn lane(id: u32, name: &str, state: &str, stuck: bool) -> Lane {
    serde_json::from_value(value!({
        "id": id, "name": name, "project": "sample", "agent": "runner", "state": state,
        "tries": 1, "waits_on": [], "wait_reason": null, "hold_until": null,
        "last_output_secs": 510, "tree": null, "stuck": stuck, "last_commit": null,
        "verdict": null, "stale_since": null
    }))
    .unwrap()
}

fn populate(store: &mut Store, home: &PrivateDir) {
    let gate = GateKey {
        project: label("sample"),
        lane: label("compile"),
        revision: label("draft"),
    };
    store
        .assess_gate(
            GateAssessment {
                key: gate.clone(),
                author: label("operator"),
                required: RequiredGate::Gates,
                tier: Tier::Low,
                sample_every: NonZeroU32::new(5).unwrap(),
            },
            NOW - 172_800,
        )
        .unwrap();
    store
        .record_gate_verdict(
            &gate,
            GateProof {
                evidence: label("linux-checks"),
                checkers: Vec::new(),
                checks_passed: true,
                verdict: Verdict::Merge,
            },
            NOW - 172_799,
        )
        .unwrap();
    for at in [NOW - 800_000, NOW - 45, NOW - 25] {
        store
            .append_audit(
                at,
                label("fleet"),
                AuditKind::RouterDecision,
                label("sample"),
                AuditData::Route {
                    chosen: Some(label("runner")),
                    candidates: 1,
                    eligible: 1,
                },
            )
            .unwrap();
    }

    store
        .record_observations(
            &[
                lane(11, "compile", "done", false),
                lane(12, "packaging", "held", true),
            ],
            NOW - 20,
        )
        .unwrap();
    store
        .sync_holds(
            HoldFeed::Core,
            vec![HoldRecord {
                target: Text::new("packaging").unwrap(),
                project: Some(label("sample")),
                account: None,
                reason: Text::new("Waiting on the packaging window").unwrap(),
                until: None,
                source: fleet_types::HoldOrigin::Operator,
                set_at: Some(NOW - 3600),
            }],
            NOW - 20,
        )
        .unwrap();
    store
        .sync_holds(HoldFeed::Guard, Vec::new(), NOW - 20)
        .unwrap();

    home.replace(
        "fleet.toml",
        br#"
[[account]]
label = "team"
owner = "operator"

[[agent]]
id = "runner"
vendor = "local"
cli = "runner"
model = "standard"
capabilities = []
cost_class = "low"
account = "team"

[[project]]
name = "sample"
owner = "operator"
allowed_agents = ["runner"]
"#,
    )
    .unwrap();
    write(
        home,
        "meters.json",
        value!({"schema": 1, "meters": [
            {"account": "team", "window": "5h", "used_pct": 30.5, "observed_at": NOW - 10, "expires_at": NOW + 50},
            {"account": "team", "window": "7d", "used_pct": 81.0, "observed_at": NOW - 600, "expires_at": NOW - 60}
        ]}),
    );
}

fn peer(root: &Path, name: &str, at: u64) -> (String, Vec<u8>) {
    let home = PrivateDir::create(&root.join(name)).unwrap();
    home.replace(
        "hosts.toml",
        format!("schema = 1\nlocal = '{name}'\npeers = []\n").as_bytes(),
    )
    .unwrap();
    let registry = Registry::load(&home).unwrap();
    let key = HostKey::initialize(&home).unwrap().public_key();
    write(
        &home,
        "health.json",
        value!({
            "schema": 1, "observed_at": at, "health": "healthy", "push_blocked": true,
            "push_block_lines": 4, "surviving_processes": 0
        }),
    );
    home.replace(
        "log-excerpts.json",
        br#"{"schema":1,"entries":[{"seq":1,"level":"error","text":"report log canary"}]}"#,
    )
    .unwrap();
    export::publish(&home, &registry, at).unwrap();
    (
        key.to_string(),
        fs::read(home.path().join("export.json")).unwrap(),
    )
}

fn seed_peers(root: &Path, home: &PrivateDir) {
    let mut inventory = String::from("schema = 1\nlocal = 'desk'\n");
    let mut peers = Vec::new();
    for (name, at) in [("build", NOW - 900), ("test", NOW - 40)] {
        let (key, bytes) = peer(root, name, at);
        write!(inventory, "\n[[peers]]\nname = '{name}'\nsigning_key = '{key}'\n[peers.transport]\ntransport = 'ssh'\naccess = '{name}-export'\njumps = []\n").unwrap();
        peers.push((name, at, bytes));
    }
    home.replace("hosts.toml", inventory.as_bytes()).unwrap();
    let registry = Registry::load(home).unwrap();
    for (name, at, bytes) in peers {
        let peer = registry.peer(&label(name)).unwrap();
        collector::record(home, &registry, peer, Some(&bytes), at).unwrap();
    }
}

#[test]
fn fixture_week_matches_markdown_and_json_goldens() {
    let temp = tempfile::tempdir().unwrap();
    let home = PrivateDir::create(&temp.path().join("desk")).unwrap();
    let mut store = Store::open(home.path(), StoreSettings::default()).unwrap();
    populate(&mut store, &home);
    seed_peers(temp.path(), &home);
    home.replace(
        "report-ledger.json",
        include_bytes!("../../tests/fixtures/report/ledger.json"),
    )
    .unwrap();
    home.replace(
        "report-watch.json",
        include_bytes!("../../tests/fixtures/report/watch.json"),
    )
    .unwrap();
    home.replace(
        "report-questions.json",
        include_bytes!("../../tests/fixtures/report/questions.json"),
    )
    .unwrap();
    write(
        &home,
        "report-drain.json",
        value!({
            "schema": 1, "state": "drained", "observed_at": NOW - 15, "expires_at": NOW + 50, "evidence": "evening-check"
        }),
    );

    let report = build(home.path(), Window::parse("7d", NOW).unwrap()).unwrap();
    let markdown = markdown(&report);
    let mut output = Vec::new();
    json(&report, &mut output).unwrap();
    let json = String::from_utf8(output).unwrap();
    assert_eq!(
        markdown,
        include_str!("../../tests/fixtures/report/expected.md")
    );
    assert_eq!(
        json,
        include_str!("../../tests/fixtures/report/expected.json")
    );

    let markdown_claims: Vec<_> = markdown
        .lines()
        .filter(|line| line.starts_with("- "))
        .collect();
    let claims: Vec<_> = report
        .sections
        .iter()
        .flat_map(|section| &section.claims)
        .collect();
    assert_eq!(markdown_claims.len(), claims.len());
    let document: Value = serde_json::from_str(&json).unwrap();
    let json_claims: Vec<_> = document["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|section| section["claims"].as_array().unwrap())
        .collect();
    assert_eq!(json_claims.len(), claims.len());
    for ((line, claim), row) in markdown_claims.iter().zip(claims).zip(json_claims) {
        assert_eq!(row["text"], claim.text);
        match &claim.evidence {
            Some(evidence) => {
                assert_eq!(row["evidence"]["id"], evidence.id);
                assert_eq!(row["evidence"]["level"], value!(evidence.level));
                assert!(line.ends_with(&format!("({} `{}`)", evidence.level.label(), evidence.id)));
            }
            None => {
                assert_eq!(row["evidence"], "no evidence");
                assert!(line.ends_with("(no evidence)"));
            }
        }
    }
    assert!(markdown.contains("build is stale. Last verified snapshot is 900 seconds old."));
    assert!(!markdown.contains("build is fresh"));
    assert!(!json.contains("report log canary"));
    assert!(!json.contains("Old decision"));
    assert!(markdown.contains("Safe shutdown is unconfirmed"));
}

#[test]
fn drain_needs_current_evidence_and_active_work_blocks_shutdown() {
    let temp = tempfile::tempdir().unwrap();
    let home = PrivateDir::create(&temp.path().join("desk")).unwrap();
    let mut store = Store::open(home.path(), StoreSettings::default()).unwrap();
    let window = Window::parse("1h", NOW).unwrap();
    home.replace("hosts.toml", b"schema = 1\nlocal = 'desk'\npeers = []\n")
        .unwrap();
    store
        .record_observations(&[lane(1, "build", "stopped", false)], NOW)
        .unwrap();
    let shutdown = || {
        build(home.path(), window)
            .unwrap()
            .sections
            .pop()
            .unwrap()
            .claims
            .remove(0)
            .text
    };
    assert!(shutdown().contains("unconfirmed"));
    write(
        &home,
        "report-drain.json",
        value!({
            "schema": 1, "state": "drained", "observed_at": NOW - 5, "expires_at": NOW + 20, "evidence": "drain-check"
        }),
    );
    assert!(shutdown().starts_with("Safe to shut down"));
    store
        .record_observations(&[lane(1, "build", "running", false)], NOW)
        .unwrap();
    assert!(shutdown().contains("unsafe while work or processes are active"));
}

#[test]
fn report_window_accepts_durations_and_offsets() {
    assert_eq!(Window::parse("7d", NOW).unwrap().since, NOW - 604_800);
    assert_eq!(
        Window::parse("1970-01-01T02:00:00+01:00", NOW)
            .unwrap()
            .since,
        3600
    );
    for bad in [
        "",
        "0h",
        "31d",
        "2027-01-01T00:00:00Z",
        "18446744073709551615d",
    ] {
        assert!(Window::parse(bad, NOW).is_err(), "{bad}");
    }
}

/// Shared RFC 3339 inputs with the instant each names, or null when refused.
fn timestamp_cases() -> Vec<(String, Option<(i64, u32)>)> {
    let rows: serde_json::Value = serde_json::from_str(include_str!(
        "../../../fleet-types/tests/fixtures/rfc3339.json"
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
fn report_window_start_is_the_second_the_timestamp_names() {
    for (input, instant) in timestamp_cases() {
        let seconds = instant.and_then(|(seconds, _)| u64::try_from(seconds).ok());
        let start = Window::parse(&input, u64::MAX).map(|window| window.since);
        assert_eq!(start.ok(), seconds, "{input:?}");
    }
}

#[test]
fn open_questions_are_listed_from_the_second_they_were_asked() {
    let temp = tempfile::tempdir().unwrap();
    let home = PrivateDir::create(&temp.path().join("desk")).unwrap();
    for (input, instant) in timestamp_cases() {
        write(
            &home,
            "report-questions.json",
            value!({"status": "ok", "stale_since": null, "data": {"skipped": 0, "questions": [
                {"id": "pick", "text": "Which?", "status": "open", "asked_at": input,
                 "recommended_default": null}
            ]}}),
        );
        let listed = |now| {
            let mut section = Section {
                title: "Decisions",
                claims: Vec::new(),
            };
            let window = Window { since: 0, now };
            recorded::decisions(Some(&home), window, &mut section);
            assert_eq!(section.claims.len(), 1, "{input:?}");
            section.claims[0].text.starts_with("pick recorded open")
        };
        let Some(seconds) = instant.and_then(|(seconds, _)| u64::try_from(seconds).ok()) else {
            assert!(!listed(u64::MAX), "{input:?}");
            continue;
        };
        assert!(listed(seconds), "{input:?}");
        if let Some(before) = seconds.checked_sub(1) {
            assert!(!listed(before), "{input:?}");
        }
    }
}

#[test]
fn report_dates_are_written_to_the_minute_in_utc() {
    for (seconds, text) in [
        (0, "1970-01-01 00:00 UTC"),
        (59, "1970-01-01 00:00 UTC"),
        (86_399, "1970-01-01 23:59 UTC"),
        (951_782_400, "2000-02-29 00:00 UTC"),
        (1_796_475_600, "2026-12-05 13:00 UTC"),
        (4_102_444_800, "2100-01-01 00:00 UTC"),
        (253_402_207_201, "9999-12-30 22:00 UTC"),
        (253_402_300_799, "9999-12-31 23:59 UTC"),
        (253_402_300_800, "253402300800"),
        (u64::MAX, "18446744073709551615"),
    ] {
        assert_eq!(date(seconds), text);
    }
}

#[test]
fn public_text_rejects_secrets_straddling_the_truncation_limit() {
    let prefix = "a".repeat(500);
    let token = format!("{}{}", "ghp_", "0123456789abcdefghij");
    let straddling = format!("{prefix}{token}");
    let sanitized = public_text(&straddling);
    assert_eq!(sanitized, "[unavailable]");
    assert!(!sanitized.contains("ghp_"));

    let split_by_ansi = format!("{prefix}{}01234567\x1b[31m89abcdefghij", "ghp_");
    let sanitized_ansi = public_text(&split_by_ansi);
    assert_eq!(sanitized_ansi, "[unavailable]");
    assert!(!sanitized_ansi.contains("ghp_"));

    let benign_long = format!("\x1b[31m{}\x1b[0m", "b".repeat(520));
    assert_eq!(public_text(&benign_long), "b".repeat(512));

    let temp = tempfile::tempdir().unwrap();
    let home = PrivateDir::create(&temp.path().join("desk")).unwrap();
    write(
        &home,
        "report-questions.json",
        value!({
            "status": "ok",
            "stale_since": null,
            "data": {
                "skipped": 0,
                "questions": [{
                    "id": "secret-check",
                    "text": straddling,
                    "status": "open",
                    "asked_at": "2026-12-05T12:00:00Z",
                    "recommended_default": null
                }]
            }
        }),
    );
    let report = build(home.path(), Window::parse("1d", NOW).unwrap()).unwrap();
    let md = markdown(&report);
    let mut json_out = Vec::new();
    json(&report, &mut json_out).unwrap();
    let json_text = String::from_utf8(json_out).unwrap();
    assert!(md.contains(r"\[unavailable\]"));
    assert!(!md.contains("ghp_"));
    assert!(json_text.contains("[unavailable]"));
    assert!(!json_text.contains("ghp_"));
}
