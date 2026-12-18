use super::*;
use crate::sign::HostKey;
use fleet_types::{GuardState, Health, HostStatus, LaneCounts};

#[test]
fn unescappable_peer_excerpt_marks_peer_stale_without_failing_collection() {
    let temp = tempfile::tempdir().unwrap();
    let sender = PrivateDir::create(&temp.path().join("sender")).unwrap();
    let receiver = PrivateDir::create(&temp.path().join("receiver")).unwrap();
    sender
        .replace("hosts.toml", b"schema = 1\nlocal = 'build'\npeers = []\n")
        .unwrap();
    let owner = Registry::load(&sender).unwrap();
    let key = HostKey::initialize(&sender).unwrap();
    let pub_key = key.public_key();
    receiver
        .replace(
            "hosts.toml",
            format!(
                "schema = 1\nlocal = 'desk'\n[[peers]]\nname = 'build'\nsigning_key = '{pub_key}'\n\
                 [peers.transport]\ntransport = 'mesh'\naddress = '192.0.2.1:9620'\n"
            )
            .as_bytes(),
        )
        .unwrap();
    let registry = Registry::load(&receiver).unwrap();
    let peer = registry.peer(&"build".parse().unwrap()).unwrap();

    export::publish(&sender, &owner, 1000).unwrap();
    let good = std::fs::read(sender.path().join("export.json")).unwrap();
    assert!(record(&receiver, &registry, peer, Some(&good), 1001)
        .unwrap()
        .is_some());
    assert_eq!(
        views(&receiver, &registry, 1001).unwrap()[0].freshness,
        Freshness::Fresh
    );

    let tricky = format!("{}{} \n", "authorization: ", "bearer");
    let rows: excerpts::Excerpts = serde_json::from_value(serde_json::json!([
        {"seq": 1, "level": "error", "text": tricky}
    ]))
    .unwrap();
    let digest = excerpts::digest(Some(&rows)).unwrap();
    let status = HostStatus {
        schema: Version,
        host: "build".parse().unwrap(),
        lanes: LaneCounts {
            running: 0,
            waiting: 0,
            held: 0,
        },
        presence: Bounded::new(Vec::new()).unwrap(),
        health: Health::Healthy,
        guard: GuardState::Unknown,
        push_blocked: None,
        push_block_lines: None,
        surviving_processes: 0,
        generation: 2,
        issued_at: 1002,
        expires_at: 1302,
        resources: None,
        excerpt_digest: digest,
    };
    let signed = key.sign(b"oxidepm-fleet-status-v1", status).unwrap();
    let wire = serde_json::to_vec(&serde_json::json!({
        "payload": signed.payload,
        "signature": signed.signature,
        "excerpts": rows,
    }))
    .unwrap();

    assert!(record(&receiver, &registry, peer, Some(&wire), 1003)
        .unwrap()
        .is_none());
    let view = views(&receiver, &registry, 1003).unwrap().remove(0);
    assert_eq!(view.freshness, Freshness::Stale);
    assert_eq!(view.status.unwrap().generation, 1);
}
