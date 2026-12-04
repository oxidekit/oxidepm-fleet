use fleet_types::{GateKey, Label, RequiredGate, Tier};
use fleetd::gate::{Diff, Policy};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    paths: Vec<String>,
    added: u64,
    removed: u64,
    public: bool,
    tier: Tier,
}

fn label(value: &str) -> Label {
    Label::new(value).unwrap()
}

fn diff(paths: Vec<String>, added: u64, removed: u64, public: bool) -> Diff {
    Diff {
        key: GateKey {
            project: label("sample"),
            lane: label("local"),
            revision: label("revision"),
        },
        author: label("owner"),
        paths,
        added,
        removed,
        public,
    }
}

#[test]
fn default_policy_classifies_fixture_diffs_and_requires_only_gates() {
    let policy = Policy::parse("").unwrap();
    let fixtures: Vec<Case> =
        serde_json::from_str(include_str!("fixtures/gate-diffs.json")).unwrap();
    assert!(fixtures.len() >= 20);
    for case in fixtures {
        let paths = case.paths.clone();
        let result = policy
            .classify(diff(case.paths, case.added, case.removed, case.public))
            .unwrap();
        assert_eq!(
            result.tier, case.tier,
            "{paths:?} {} {}",
            case.added, case.removed
        );
        assert_eq!(result.required, RequiredGate::Gates);
        assert_eq!(result.sample_every.get(), 5);
    }
}

#[test]
fn a_project_can_require_high_tier_and_independent_evidence() {
    let strict = Policy::parse("all_high = true\nhigh_required = 'extra'").unwrap();
    let row = strict
        .classify(diff(vec!["README.md".into()], 1, 0, false))
        .unwrap();
    assert_eq!(row.tier, Tier::High);
    assert_eq!(row.required, RequiredGate::Extra);
    let low = Policy::parse("low_required = 'none'").unwrap();
    assert_eq!(
        low.classify(diff(vec!["README.md".into()], 0, 0, false))
            .unwrap()
            .required,
        RequiredGate::None
    );
}

#[test]
fn unsafe_paths_and_invalid_rules_are_refused() {
    for text in [
        "sample_every = 0",
        "high_required = 'none'",
        "high_paths = ['[']",
        "other = true",
    ] {
        assert!(Policy::parse(text).is_err(), "{text}");
    }
    let policy = Policy::parse("").unwrap();
    for path in [
        "/tmp/file.txt",
        "../file.txt",
        "dir/../file.txt",
        "",
        "file\n.txt",
    ] {
        assert!(
            policy
                .classify(diff(vec![path.into()], 1, 0, false))
                .is_err(),
            "{path}"
        );
    }
}
