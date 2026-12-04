use fleet_fed::{
    handoff::{self, Policy},
    registry::Registry,
    sign::HostKey,
};
use fleet_store::private::PrivateDir;
use fleet_types::{Bounded, HandoffRight, HandoffScope, ScopePath};
use serde_json::{json, Value};

fn rig(root: &std::path::Path, host: &str) -> (PrivateDir, HostKey) {
    let home = PrivateDir::create(&root.join(host)).unwrap();
    let key = HostKey::initialize(&home).unwrap();
    (home, key)
}

fn registry(home: &PrivateDir, local: &str, peer: &str, key: &HostKey) -> Registry {
    home.replace("hosts.toml", format!(
        "schema = 1\nlocal = '{local}'\n[[peers]]\nname = '{peer}'\nsigning_key = '{}'\n         [peers.transport]\ntransport = 'mesh'\naddress = '192.0.2.1:9620'\n", key.public_key(),
    ).as_bytes()).unwrap();
    Registry::load(home).unwrap()
}

fn scope(path: &str, branch: &str) -> HandoffScope {
    let parse = |value: &str| ScopePath::try_from(value.to_owned()).unwrap();
    HandoffScope {
        paths: Bounded::new(vec![parse(path)]).unwrap(),
        branches: Bounded::new(vec![parse(branch)]).unwrap(),
    }
}

#[test]
fn verifies_only_the_enrolled_host_time_and_scope() {
    let temp = tempfile::tempdir().unwrap();
    let (sender, key) = rig(temp.path(), "build");
    let (receiver, other_key) = rig(temp.path(), "desk");
    let source = registry(&sender, "build", "desk", &other_key);
    let dest = registry(&receiver, "desk", "build", &key);
    receiver.replace("handoff-policy.toml", b"schema = 1\ninbox = 'operator'\n        [[peers]]\nhost = 'build'\nrights = ['work-in-own-branch']\n        paths = ['crates/app']\nbranches = ['fleet/desk']\n").unwrap();
    let policy = Policy::load(&receiver).unwrap();
    let issue = |path, branch| {
        handoff::issue(
            &source,
            &key,
            "build-app".parse().unwrap(),
            "desk".parse().unwrap(),
            scope(path, branch),
            Bounded::new(vec![HandoffRight::WorkInOwnBranch]).unwrap(),
            (1000, 1300),
        )
        .unwrap()
    };
    let offer = issue("crates/app/src", "fleet/desk/build-app");
    let bytes = serde_json::to_vec(&offer).unwrap();
    assert_eq!(
        handoff::verify(&bytes, &dest, &policy, 1000).unwrap(),
        offer
    );
    assert!(handoff::verify(&bytes, &dest, &policy, 999).is_err());
    assert!(handoff::verify(&bytes, &dest, &policy, 1300).is_err());
    for over_scope in [
        issue("crates/application", "fleet/desk/build-app"),
        issue("crates/app", "fleet/desktop/build-app"),
    ] {
        assert!(handoff::verify(
            &serde_json::to_vec(&over_scope).unwrap(),
            &dest,
            &policy,
            1000
        )
        .is_err());
    }
    let wrong_host = registry(&receiver, "other", "build", &key);
    assert!(handoff::verify(&bytes, &wrong_host, &policy, 1000).is_err());
    let wrong_key = registry(&receiver, "desk", "build", &other_key);
    assert!(handoff::verify(&bytes, &wrong_key, &policy, 1000).is_err());
    let mut tampered = offer;
    tampered.payload.handoff.task = "different".parse().unwrap();
    assert!(handoff::verify(
        &serde_json::to_vec(&tampered).unwrap(),
        &dest,
        &policy,
        1000
    )
    .is_err());
}

#[test]
fn handoff_wire_fields_are_an_allow_list() {
    let temp = tempfile::tempdir().unwrap();
    let (sender, key) = rig(temp.path(), "build");
    let (_, peer_key) = rig(temp.path(), "desk");
    let registry = registry(&sender, "build", "desk", &peer_key);
    let envelope = handoff::issue(
        &registry,
        &key,
        "build-app".parse().unwrap(),
        "desk".parse().unwrap(),
        scope("crates/app", "fleet/desk/build-app"),
        Bounded::new(vec![HandoffRight::WorkInOwnBranch]).unwrap(),
        (1000, 1300),
    )
    .unwrap();
    let record = handoff::record(&envelope, "desk".parse().unwrap()).unwrap();
    let object: Value = serde_json::from_slice(&record.envelope).unwrap();
    assert_eq!(
        object,
        json!({
            "payload": {"issued_at": 1000, "handoff": {
                "schema": 1, "task": "build-app", "from_host": "build", "to_host": "desk",
                "scope": {"paths": ["crates/app"], "branches":["fleet/desk/build-app"]},
                "rights": ["work-in-own-branch"], "expires_at": 1300, "nonce": record.nonce,
            }},
            "signature": envelope.signature
        })
    );
    for field in ["session_id", "credential", "command"] {
        let mut invalid = object.clone();
        invalid["payload"]["handoff"][field] = json!("synthetic-identifier");
        assert!(serde_json::from_value::<handoff::SignedOffer>(invalid).is_err());
    }
    for right in ["exec", "shell", "credential", "secret"] {
        let mut invalid = object.clone();
        invalid["payload"]["handoff"]["rights"] = json!([right]);
        assert!(serde_json::from_value::<handoff::SignedOffer>(invalid).is_err());
    }
}
