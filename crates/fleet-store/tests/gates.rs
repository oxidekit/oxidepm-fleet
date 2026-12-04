use std::num::NonZeroU32;
use std::os::unix::fs::PermissionsExt;

use fleet_store::{Sampling, Store, StoreError, StoreSettings};
use fleet_types::{
    AuditData, AuditKind, GateAssessment, GateKey, GateProof, Label, RequiredGate, Tier, Verdict,
};

fn label(value: &str) -> Label {
    Label::new(value).unwrap()
}

fn assessment(revision: usize, required: RequiredGate) -> GateAssessment {
    GateAssessment {
        key: GateKey {
            project: label("sample"),
            lane: label("docs"),
            revision: label(&revision.to_string()),
        },
        author: label("owner"),
        tier: Tier::Low,
        required,
        sample_every: NonZeroU32::new(5).unwrap(),
    }
}

fn proof(verdict: Verdict, evidence: &str, passed: bool, checkers: &[&str]) -> GateProof {
    GateProof {
        verdict,
        evidence: label(evidence),
        checks_passed: passed,
        checkers: checkers.iter().map(|value| label(value)).collect(),
    }
}

fn store() -> (tempfile::TempDir, Store) {
    let home = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Store::open(home.path(), StoreSettings::default()).unwrap();
    (home, store)
}

#[test]
fn a_second_round_requires_hold_and_a_merged_revision_is_closed() {
    let (home, mut store) = store();
    let assessment = assessment(1, RequiredGate::OneReview);
    let key = &assessment.key;
    assert_eq!(store.assess_gate(assessment.clone(), 1).unwrap().round, 0);
    assert_eq!(store.assess_gate(assessment.clone(), 2).unwrap().round, 0);
    assert!(matches!(
        store.record_gate_verdict(key, proof(Verdict::Merge, "initial", false, &["peer"]), 2),
        Err(StoreError::GateChecks)
    ));
    assert!(matches!(
        store.record_gate_verdict(key, proof(Verdict::Merge, "initial", true, &["owner"]), 2),
        Err(StoreError::GateIndependence)
    ));
    assert_eq!(
        store
            .record_gate_verdict(key, proof(Verdict::Hold, "initial", false, &["peer"]), 3)
            .unwrap()
            .round,
        1
    );
    assert!(matches!(
        store.record_gate_verdict(key, proof(Verdict::Merge, "initial", true, &["peer"]), 4),
        Err(StoreError::GateEvidenceUsed)
    ));
    drop(store);
    let mut store = Store::open(home.path(), StoreSettings::default()).unwrap();
    assert_eq!(
        store
            .record_gate_verdict(key, proof(Verdict::Merge, "second", true, &["peer"]), 5)
            .unwrap()
            .round,
        2
    );
    assert!(matches!(
        store.record_gate_verdict(key, proof(Verdict::Hold, "third", true, &["peer"]), 6),
        Err(StoreError::GateClosed)
    ));
    assert_eq!(store.verify_chain().unwrap(), 3);
    assert_eq!(
        store.gate(key).unwrap().unwrap().verdict,
        Some(Verdict::Merge)
    );
}

#[test]
fn gates_only_accepts_author_evidence_and_extra_requires_two_distinct_checkers() {
    let (_home, mut store) = store();
    let default = assessment(1, RequiredGate::Gates);
    let key = &default.key;
    store.assess_gate(default.clone(), 0).unwrap();
    assert_eq!(
        store
            .record_gate_verdict(key, proof(Verdict::Merge, "gates", true, &["owner"]), 1)
            .unwrap()
            .round,
        1
    );
    assert!(matches!(
        store.record_gate_verdict(key, proof(Verdict::Merge, "again", true, &["owner"]), 2),
        Err(StoreError::GateClosed)
    ));

    let strict = assessment(2, RequiredGate::Extra);
    let key = &strict.key;
    store.assess_gate(strict.clone(), 2).unwrap();
    for checkers in [&["peer"][..], &["peer", "peer"], &["peer", "owner"]] {
        assert!(matches!(
            store.record_gate_verdict(key, proof(Verdict::Merge, "strict", true, checkers), 3),
            Err(StoreError::GateIndependence)
        ));
    }
    assert_eq!(
        store
            .record_gate_verdict(
                key,
                proof(Verdict::Merge, "strict", true, &["peer", "second"]),
                4
            )
            .unwrap()
            .checkers
            .len(),
        2
    );
}

#[test]
fn low_sampling_tightens_above_five_percent_and_logs_the_interval() {
    let (_home, mut store) = store();
    let standard = NonZeroU32::new(5).unwrap();
    assert_eq!(
        Sampling {
            sampled: 20,
            held: 1,
            low_seen: 100
        }
        .interval(standard),
        5
    );
    assert_eq!(
        Sampling {
            sampled: 19,
            held: 1,
            low_seen: 95
        }
        .interval(standard),
        1
    );
    for index in 1..=5 {
        let row = store
            .assess_gate(assessment(index, RequiredGate::Gates), index as u64)
            .unwrap();
        assert_eq!(row.sampled, index == 5);
        if row.sampled {
            store
                .record_gate_verdict(
                    &row.assessment.key,
                    proof(Verdict::Hold, "sample", false, &[]),
                    6,
                )
                .unwrap();
        }
    }
    let row = store
        .assess_gate(assessment(6, RequiredGate::Gates), 7)
        .unwrap();
    assert!(row.sampled);
    assert_eq!(row.sampling_interval, 1);
    let counts = store.gate_sampling(&row.assessment.key.project).unwrap();
    assert_eq!((counts.low_seen, counts.sampled, counts.held), (6, 1, 1));
    let audit = store.audit_entries(10).unwrap();
    assert!(matches!(
        audit.last().unwrap().data,
        AuditData::Gate {
            interval: 1,
            sampled: true,
            ..
        }
    ));
    assert_eq!(audit.last().unwrap().kind, AuditKind::GateAssessed);
}
