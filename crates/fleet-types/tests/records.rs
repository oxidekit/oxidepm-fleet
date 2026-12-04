use std::fmt::Debug;

use fleet_types::*;
use schemars::JsonSchema;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

fn round_trip<T: DeserializeOwned + Serialize + PartialEq + Debug + JsonSchema>(
    name: &str,
    value: Value,
) {
    let decoded: T = serde_json::from_value(value).unwrap();
    let encoded = serde_json::to_value(&decoded).unwrap();
    assert_eq!(
        serde_json::from_value::<T>(encoded.clone()).unwrap(),
        decoded
    );

    let mut invalid = encoded.clone();
    invalid["schema"] = json!(2);
    assert!(serde_json::from_value::<T>(invalid).is_err());

    let mut invalid = encoded;
    invalid["extra"] = Value::Null;
    assert!(serde_json::from_value::<T>(invalid).is_err());

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    let schema = std::fs::read_to_string(root.join(format!("{name}.schema.json"))).unwrap();
    let schema: Value = serde_json::from_str(&schema).unwrap();
    assert_eq!(
        schema,
        serde_json::to_value(schemars::schema_for!(T)).unwrap()
    );
}

#[test]
fn public_records_round_trip_and_match_their_schemas() {
    let samples: Value = serde_json::from_str(include_str!("fixtures/records.json")).unwrap();
    let lane: Lane = serde_json::from_value(samples["lane"].clone()).unwrap();
    assert_eq!(serde_json::to_value(lane).unwrap(), samples["lane"]);
    for extra in ["schema", "extra"] {
        let mut invalid = samples["lane"].clone();
        invalid[extra] = json!(2);
        assert!(serde_json::from_value::<Lane>(invalid).is_err());
    }
    let mut invalid = samples["lane"].clone();
    invalid.as_object_mut().unwrap().remove("last_output_secs");
    assert!(serde_json::from_value::<Lane>(invalid).is_err());
    let schema: Value =
        serde_json::from_str(include_str!("../../../schemas/lane.schema.json")).unwrap();
    assert_eq!(
        schema,
        serde_json::to_value(schemars::schema_for!(Lane)).unwrap()
    );
    round_trip::<Agent>("agent", samples["agent"].clone());
    round_trip::<AccountLabel>("account-label", samples["account-label"].clone());
    round_trip::<QuotaMeter>("quota-meter", samples["quota-meter"].clone());
    round_trip::<Hold>("hold", samples["hold"].clone());
    round_trip::<Gate>("gate", samples["gate"].clone());
    round_trip::<Plan>("plan", samples["plan"].clone());
    round_trip::<Message>("message", samples["message"].clone());
    round_trip::<HostStatus>("host-status", samples["host-status"].clone());
    round_trip::<Handoff>("handoff", samples["handoff"].clone());
    round_trip::<AuditEntry>("audit-entry", samples["audit-entry"].clone());
    round_trip::<Session>("session", samples["session"].clone());
    round_trip::<Heartbeat>("heartbeat", samples["heartbeat"].clone());
}

#[test]
fn validates_display_text_before_and_after_cleaning() {
    type Short = Text<8>;
    assert!(Short::new("a".repeat(9)).is_err());
    assert!(Short::new("🦀🦀").is_ok());
    assert!(Short::new("🦀🦀a").is_err());
    assert_eq!(Short::new("a\u{202e}b").unwrap().as_str(), "ab");
    assert!(serde_json::from_value::<Short>(json!({"value": "abc", "untrusted": false})).is_err());
    assert!(
        serde_json::from_value::<Short>(json!({"value": "a\u{202e}b", "untrusted": true})).is_err()
    );

    let credential = format!("{}{}", "ghp_", "x".repeat(36));
    assert!(Text::<8>::new(credential).is_err());
    let split = format!("gh\u{202e}p_{}", "x".repeat(36));
    assert!(Text::<64>::new(split).is_err());
    assert!(Label::new("person@example.invalid").is_err());
    assert!(Label::new("a".repeat(40)).is_ok());
    assert!(Label::new("a".repeat(41)).is_err());
    assert!(serde_json::from_value::<Bounded<Label, 2>>(json!(["a", "b"])).is_ok());
    assert!(serde_json::from_value::<Bounded<Label, 2>>(json!(["a", "b", "c"])).is_err());
    assert!(MessageTtl::try_from(MessageTtl::MAX).is_ok());
    assert!(MessageTtl::try_from(MessageTtl::MAX + 1).is_err());
    for hash in ["a".repeat(40), "b".repeat(64)] {
        assert!(Text::<64>::new(hash).is_ok());
    }
}

#[test]
fn rejects_secret_shapes_without_rejecting_public_identifiers() {
    let inputs = [
        format!("{}{}", "gho_", "b".repeat(30)),
        format!("{}{}", "github_pat_", "c".repeat(40)),
        format!("{}{}", "sk-", "d".repeat(30)),
        format!("{}{}", "xoxp-", "e".repeat(30)),
        format!("{}{}", "AKIA", "X".repeat(16)),
        format!("-----BEGIN {}-----", "PRIVATE KEY"),
        ["eyJhbGciOiJI", "eyJzdWIiOiIx", "opaque"].join("."),
        ["Authorization:", "Bearer", "example"].join(" "),
    ];
    for input in inputs {
        assert!(reject_secret_like(&input).is_err());
    }
    for value in ["0".repeat(32), "b".repeat(40), "a".repeat(64)] {
        assert!(reject_secret_like(&value).is_ok());
    }
}

#[test]
fn handoff_rights_are_limited_to_the_three_local_intents() {
    let schema = serde_json::to_value(schemars::schema_for!(HandoffRight)).unwrap();
    assert_eq!(
        schema["enum"],
        json!(["read-status", "deliver-message", "work-in-own-branch"])
    );
    assert!(serde_json::from_value::<HandoffRight>(json!("push")).is_err());
}
