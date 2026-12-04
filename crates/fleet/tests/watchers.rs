use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{json, Value};

const FIXTURE: &str = include_str!("../../fleetd/tests/fixtures/watchers.json");

fn watch(home: &Path, history: &str) -> Output {
    let file = home.join("history.json");
    let state = home.join("state");
    fs::write(&file, history).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_fleet"))
        .env("FLEET_HOME", &state)
        .args(["watch", "--fixture"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(!state.exists());
    assert_eq!(fs::read_to_string(file).unwrap(), history);
    result
}

fn replay() -> Value {
    let home = tempfile::tempdir().unwrap();
    let result = watch(home.path(), FIXTURE);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn changed(frame: &Value, delta: &str, kind: &str) -> bool {
    frame[delta]
        .as_array()
        .unwrap()
        .iter()
        .any(|condition| condition["kind"] == kind)
}

#[test]
fn shortage_and_inactivity_alert_once_resolve_and_can_return() {
    let report = replay();
    let frames = &report["frames"];
    assert_eq!(frames[0]["queue"]["target_plans"], 4);
    assert!(changed(&frames[0], "raised", "plan_queue_short"));
    assert!(!changed(&frames[1], "raised", "plan_queue_short"));
    assert!(changed(&frames[2], "cleared", "plan_queue_short"));

    assert!(!changed(&frames[3], "raised", "planner_idle"));
    assert_eq!(frames[4]["queue"]["planner_idle_secs"], 10);
    assert!(changed(&frames[4], "raised", "planner_idle"));
    assert!(!changed(&frames[5], "raised", "planner_idle"));
    assert!(changed(&frames[6], "cleared", "planner_idle"));
    assert!(changed(&frames[6], "raised", "plan_queue_short"));
    assert!(changed(&frames[7], "cleared", "plan_queue_short"));
}

#[test]
fn distinct_attempts_on_the_same_branch_trigger_one_hold_proposal() {
    let report = replay();
    let frames = report["frames"].as_array().unwrap();
    for frame in &frames[..3] {
        assert!(!changed(frame, "raised", "rejection_loop"));
    }
    let rejection = frames[3]["raised"]
        .as_array()
        .unwrap()
        .iter()
        .find(|condition| condition["kind"] == "rejection_loop")
        .unwrap();
    assert_eq!(
        rejection["hold"],
        json!({"lane":"storage","branch":"refs/heads/store"})
    );
    assert!(!changed(&frames[4], "raised", "rejection_loop"));
    assert!(changed(&frames[5], "cleared", "rejection_loop"));
}

#[test]
fn two_distinct_cycles_for_the_same_diff_flag_the_revert_loop() {
    let report = replay();
    let frames = report["frames"].as_array().unwrap();
    for frame in &frames[..8] {
        assert!(!changed(frame, "raised", "revert_loop"));
    }
    assert!(changed(&frames[8], "raised", "revert_loop"));
    assert!(!changed(&frames[9], "raised", "revert_loop"));
    assert_eq!(report["active"][0]["kind"], "revert_loop");
    assert_eq!(report["active"][0]["hold"]["lane"], "storage");
}

#[test]
fn reconciliation_reports_opposite_completion_conflicts_and_source_ages() {
    let report = replay();
    let frames = &report["frames"];
    let build = &frames[0]["lanes"][0];
    let docs = &frames[0]["lanes"][1];
    assert_eq!(build["lane"], "build");
    assert_eq!(build["issues"][0]["message"], "merged but lane open");
    assert_eq!(
        build["git"]["recorded"]["value"]["integration"]["commit"],
        "build-merge"
    );
    assert_eq!(build["ledger"]["freshness"], "missing");
    assert_eq!(docs["ledger"]["freshness"], "stale");
    assert_eq!(docs["ledger"]["age_secs"], 5);
    let issues = docs["issues"].as_array().unwrap();
    for (kind, source) in [
        ("done_without_merge", None),
        ("dirty_worktree", None),
        ("revision_mismatch", Some("git")),
        ("state_mismatch", Some("dashboard")),
        ("stale", Some("ledger")),
    ] {
        assert!(issues
            .iter()
            .any(|issue| { issue["kind"] == kind && issue["source"].as_str() == source }));
    }
    assert!(issues
        .iter()
        .any(|issue| issue["message"] == "lane says done, branch not merged"));
    assert_eq!(frames[1]["raised"], json!([]));
    assert_eq!(frames[2]["lanes"][0]["view"]["freshness"], "stale");
    assert!(frames[2]["cleared"]
        .as_array()
        .unwrap()
        .iter()
        .any(|condition| { condition["issue"]["kind"] == "done_without_merge" }));
    assert_eq!(frames[3]["lanes"][0]["issues"], json!([]));
}

#[test]
fn rejects_backwards_frames_future_sources_and_duplicate_lanes() {
    let home = tempfile::tempdir().unwrap();
    let sample: Value = serde_json::from_str(FIXTURE).unwrap();
    let mut reversed = sample.clone();
    reversed["frames"].as_array_mut().unwrap().swap(0, 1);
    let mut future = sample.clone();
    future["frames"][0]["lanes"][0]["git"]["at"] = json!(101);
    let mut duplicate = sample.clone();
    duplicate["frames"][0]["lanes"][1]["lane"] = json!("docs");
    for (invalid, expected) in [
        (reversed, "timestamps go backwards"),
        (future, "newer than its history frame"),
        (duplicate, "duplicate lane"),
    ] {
        let result = watch(home.path(), &invalid.to_string());
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(error.contains(expected), "{error}");
    }
}
