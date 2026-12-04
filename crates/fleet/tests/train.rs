use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use fleet_store::{Store, StoreSettings};
use fleet_types::{GateAssessment, GateKey, GateProof, RequiredGate, Tier, Verdict};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("../../fleetd/tests/fixtures/train.json");

fn run(home: &Path, cwd: &Path, args: &[&str]) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_fleet"))
        .current_dir(cwd)
        .env("FLEET_HOME", home)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

struct Scenario {
    home: tempfile::TempDir,
    fixture: Value,
    cwd: PathBuf,
}

impl Scenario {
    fn new() -> Self {
        let home = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        Self {
            cwd: home.path().to_owned(),
            home,
            fixture: serde_json::from_str(FIXTURE).unwrap(),
        }
    }

    fn plan(&self) -> Value {
        let fixture_path = self.home.path().join("train.json");
        fs::write(&fixture_path, self.fixture.to_string()).unwrap();
        run(
            self.home.path(),
            &self.cwd,
            &["train", "plan", "--fixture", fixture_path.to_str().unwrap()],
        )
    }

    fn gate(&self, project: &str, lane: &str, revision: &str, verdict: Verdict) {
        let mut store = Store::open(self.home.path(), StoreSettings::default()).unwrap();
        let key = GateKey {
            project: project.parse().unwrap(),
            lane: lane.parse().unwrap(),
            revision: revision.parse().unwrap(),
        };
        store
            .assess_gate(
                GateAssessment {
                    key: key.clone(),
                    author: "author".parse().unwrap(),
                    tier: Tier::High,
                    required: RequiredGate::Gates,
                    sample_every: 5.try_into().unwrap(),
                },
                1,
            )
            .unwrap();
        store
            .record_gate_verdict(
                &key,
                GateProof {
                    verdict,
                    evidence: if verdict == Verdict::Merge {
                        "checks-pass"
                    } else {
                        "checks-hold"
                    }
                    .parse()
                    .unwrap(),
                    checkers: vec![],
                    checks_passed: verdict == Verdict::Merge,
                },
                2,
            )
            .unwrap();
    }
}

fn lane<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["queue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["lane"] == name)
        .unwrap()
}

#[test]
fn roadmap_order_respects_slots_and_all_matching_area_locks() {
    let mut scenario = Scenario::new();
    let report = scenario.plan();
    assert_eq!(report["free_slots"], 2);
    let order: Vec<_> = report["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["lane"].as_str().unwrap())
        .collect();
    assert_eq!(
        &order[..5],
        [
            "queued-storage",
            "applying-storage",
            "first-docs",
            "queued-cli",
            "later-docs"
        ]
    );
    assert_eq!(
        lane(&report, "queued-storage")["reason"],
        json!({"kind":"area_busy","areas":["storage"]})
    );
    assert_eq!(lane(&report, "first-docs")["state"], "offered");
    assert_eq!(lane(&report, "queued-cli")["state"], "offered");
    assert_eq!(lane(&report, "later-docs")["reason"]["kind"], "no_slots");
    assert_eq!(lane(&report, "merged-docs")["state"], "integrated");

    scenario.fixture["config"]["applier_slots"] = json!(0);
    let report = scenario.plan();
    assert_eq!(report["free_slots"], 0);
    assert_eq!(lane(&report, "first-docs")["reason"]["kind"], "no_slots");

    scenario.fixture["config"]["applier_slots"] = json!(5);
    scenario.fixture["config"]["areas"]["shared"] = json!(["docs/**", "crates/cli/**"]);
    let report = scenario.plan();
    assert_eq!(
        lane(&report, "first-docs")["areas"],
        json!(["docs", "shared"])
    );
    assert_eq!(
        lane(&report, "queued-cli")["reason"],
        json!({"kind":"area_busy","areas":["shared"]})
    );
    assert_eq!(
        lane(&report, "later-docs")["reason"],
        json!({"kind":"area_busy","areas":["docs", "shared"]})
    );
}

#[test]
fn uncovered_paths_cannot_claim_an_applier_slot() {
    let mut scenario = Scenario::new();
    scenario.fixture["plans"][1]["paths"] = json!(["docs/first.md", "unknown/item"]);
    assert_eq!(
        lane(&scenario.plan(), "first-docs")["reason"]["kind"],
        "unmapped_area"
    );
    scenario.fixture["plans"][4]["paths"] = json!(["unknown/item"]);
    assert_eq!(
        lane(&scenario.plan(), "queued-cli")["reason"]["kind"],
        "unknown_active_area"
    );
}

#[test]
fn split_batches_need_exact_gate_verdicts_and_store_idempotent_proposals() {
    let scenario = Scenario::new();
    scenario.gate("other", "finished-storage", "store-rev", Verdict::Merge);
    scenario.gate("sample", "finished-storage", "older-rev", Verdict::Merge);
    scenario.gate("sample", "finished-storage", "store-rev", Verdict::Hold);
    scenario.gate("sample", "finished-cli", "cli-rev", Verdict::Merge);
    let report = scenario.plan();
    assert!(report["proposal"].is_null());
    assert_eq!(
        lane(&report, "finished-storage")["reason"]["kind"],
        "gate_held"
    );
    assert_eq!(report["batches"][0]["state"], "failed");

    scenario.gate("sample", "finished-storage", "store-rev", Verdict::Merge);
    let report = scenario.plan();
    assert_eq!(report["batches"][0]["state"], "split");
    assert_eq!(report["batches"][0]["children"][0]["state"], "passed");
    assert_eq!(report["batches"][0]["children"][1]["state"], "failed");
    let proposal = &report["proposal"];
    assert_eq!(proposal["base"], "base");
    assert_eq!(proposal["batch_evidence"], "storage-pass");
    assert_eq!(proposal["steps"][0]["member"]["lane"], "finished-storage");
    assert_eq!(proposal["steps"][0]["gate_evidence"], "checks-pass");
    let id = report["proposal_id"].as_str().unwrap();
    assert_eq!(scenario.plan()["proposal_id"], id);
    assert_eq!(
        run(scenario.home.path(), &scenario.cwd, &["train", "show", id]),
        *proposal
    );
}

#[test]
fn ordered_batch_evidence_expires_when_the_integration_tip_changes() {
    let mut scenario = Scenario::new();
    scenario.gate("sample", "finished-storage", "store-rev", Verdict::Merge);
    scenario.gate("sample", "finished-cli", "cli-rev", Verdict::Merge);
    scenario.fixture["review"]["checks"][0]["outcome"] = json!("passed");
    let report = scenario.plan();
    let steps = report["proposal"]["steps"].as_array().unwrap();
    assert_eq!(steps[0]["member"]["lane"], "finished-storage");
    assert_eq!(steps[1]["member"]["lane"], "finished-cli");

    scenario.fixture["review"]["checks"][0]["members"]
        .as_array_mut()
        .unwrap()
        .reverse();
    let report = scenario.plan();
    assert!(report["proposal"].is_null());
    assert_eq!(report["batches"][0]["state"], "awaiting_check");

    scenario.fixture["review"]["checks"][0]["members"]
        .as_array_mut()
        .unwrap()
        .reverse();
    scenario.fixture["review"]["integration_tip"] = json!("new-base");
    let report = scenario.plan();
    assert!(report["proposal"].is_null());
    assert_eq!(report["batches"][0]["state"], "awaiting_check");
}

#[test]
fn missing_or_moved_review_evidence_blocks_a_finished_revision() {
    let mut scenario = Scenario::new();
    let report = scenario.plan();
    assert_eq!(
        lane(&report, "finished-storage")["reason"]["kind"],
        "awaiting_verdict"
    );
    scenario.gate("sample", "finished-storage", "store-rev", Verdict::Merge);

    scenario.fixture["review"]["branches"][2]["review"]["tip"] = json!("old-review");
    assert_eq!(
        lane(&scenario.plan(), "finished-storage")["reason"]["kind"],
        "review_unavailable"
    );
    scenario.fixture["review"]["branches"][2]["tip"] = json!("new-tip");
    assert_eq!(
        lane(&scenario.plan(), "finished-storage")["reason"]["kind"],
        "branch_moved"
    );
    scenario.fixture["review"]["branches"][2]["tip"] = json!("store-rev");
    scenario.fixture["review"]["branches"][2]["review"]["tip"] = json!("store-rev");
    scenario.fixture["review"]["branches"][2]["clean"] = json!(false);
    assert_eq!(
        lane(&scenario.plan(), "finished-storage")["reason"]["kind"],
        "worktree_unconfirmed"
    );
}

#[test]
fn a_proposal_leaves_scratch_repository_refs_and_worktree_unchanged() {
    let mut scenario = Scenario::new();
    let repo = scenario.home.path().join("repo");
    fs::create_dir(&repo).unwrap();
    scenario.cwd = repo.clone();
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(&repo)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", scenario.home.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        String::from_utf8(result.stdout).unwrap().trim().to_owned()
    };

    git(&[
        "init",
        "--quiet",
        "--template=",
        "--initial-branch=main",
        "--object-format=sha1",
    ]);
    let tree = git(&["write-tree"]);
    let base = git(&["commit-tree", &tree, "-m", "Base"]);
    let revision = git(&["commit-tree", &tree, "-p", &base, "-m", "Candidate"]);
    git(&["update-ref", "refs/heads/main", &base]);
    git(&["update-ref", "refs/heads/finished-storage", &revision]);
    git(&["update-ref", "refs/review/finished-storage", &revision]);
    let refs = git(&["show-ref"]);
    let changes = git(&["status", "--porcelain"]);

    scenario.gate("sample", "finished-storage", &revision, Verdict::Merge);
    scenario.fixture["plans"][7]["phase"]["revision"] = json!(revision);
    scenario.fixture["review"]["integration_tip"] = json!(base);
    scenario.fixture["review"]["branches"][2]["tip"] = json!(revision);
    scenario.fixture["review"]["branches"][2]["review"]["tip"] = json!(revision);
    scenario.fixture["review"]["checks"][1]["base"] = json!(base);
    scenario.fixture["review"]["checks"][1]["members"][0]["revision"] = json!(revision);
    let report = scenario.plan();
    assert_eq!(
        report["proposal"]["steps"][0]["member"]["revision"],
        revision
    );
    assert_eq!(git(&["show-ref"]), refs);
    assert_eq!(git(&["status", "--porcelain"]), changes);
}
