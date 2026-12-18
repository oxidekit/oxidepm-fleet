pub(crate) mod excerpts;

use fleet_store::private::PrivateDir;
use fleet_types::{Bounded, HostStatus, Label, Version};
use serde::{Deserialize, Serialize};

use crate::export::{self, SignedStatus};
use crate::registry::{Peer, Registry};
use crate::sign::PublicKey;
use crate::{decode, encode, read_optional, Error, Result};

pub use excerpts::StoredExcerpt;

const MAX_LOGS: usize = 64;
const STATE_LIMIT: usize = 512 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct State {
    schema: Version,
    key: PublicKey,
    snapshot: SignedStatus,
    failed: bool,
    logs: Bounded<StoredExcerpt, MAX_LOGS>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Missing,
    Stale,
    Fresh,
}

#[derive(Serialize)]
pub struct HostView {
    pub host: Label,
    pub freshness: Freshness,
    pub age_seconds: Option<u64>,
    pub status: Option<HostStatus>,
}

pub struct Update {
    pub previous: Option<HostStatus>,
    pub current: HostStatus,
}

pub fn views(home: &PrivateDir, registry: &Registry, now: u64) -> Result<Vec<HostView>> {
    let mut hosts = Vec::new();
    for peer in registry.peers() {
        let state = load(home, peer)?;
        let (freshness, age_seconds) = match &state {
            None => (Freshness::Missing, None),
            Some(state) => {
                let payload = &state.snapshot.payload;
                let freshness = if state.failed || now >= payload.expires_at {
                    Freshness::Stale
                } else {
                    Freshness::Fresh
                };
                (freshness, Some(now.saturating_sub(payload.issued_at)))
            }
        };
        hosts.push(HostView {
            host: peer.name.clone(),
            freshness,
            age_seconds,
            status: state.map(|state| state.snapshot.payload),
        });
    }
    hosts.sort_by(|a, b| a.host.cmp(&b.host));
    Ok(hosts)
}

pub fn logs(home: &PrivateDir, peer: &Peer) -> Result<Vec<StoredExcerpt>> {
    Ok(load(home, peer)?.map_or_else(Vec::new, |entry| entry.logs.to_vec()))
}

pub fn record(
    home: &PrivateDir,
    registry: &Registry,
    peer: &Peer,
    bytes: Option<&[u8]>,
    now: u64,
) -> Result<Option<Update>> {
    let _lock = home.lock(&format!(".collect-{}.lock", peer.name))?;
    let mut prior = load(home, peer)?;
    let verified = bytes
        .and_then(|bytes| export::verified_export(bytes, registry, &peer.name, now).ok())
        .filter(|(snapshot, _)| {
            prior.as_ref().is_none_or(|prior| {
                let previous = &prior.snapshot;
                snapshot == previous
                    || (snapshot.payload.generation > previous.payload.generation
                        && snapshot.payload.issued_at >= previous.payload.issued_at)
            })
        });
    let Some((snapshot, excerpts)) = verified else {
        if let Some(mut prior) = prior.filter(|entry| !entry.failed) {
            prior.failed = true;
            save(home, peer, &prior)?;
        }
        return Ok(None);
    };
    if let Some(matching) = prior.as_mut().filter(|entry| entry.snapshot == snapshot) {
        if matching.failed {
            matching.failed = false;
            save(home, peer, matching)?;
        }
        return Ok(None);
    }

    let (previous, mut logs) = prior.map_or_else(
        || (None, Vec::new()),
        |entry| (Some(entry.snapshot.payload), entry.logs.to_vec()),
    );
    let last = logs.last().map_or(0, |row| row.seq);
    for row in excerpts {
        if row.seq > last {
            logs.push(row);
        }
    }
    logs.drain(..logs.len().saturating_sub(MAX_LOGS));
    let current = snapshot.payload.clone();
    save(
        home,
        peer,
        &State {
            schema: Version,
            key: peer.signing_key,
            snapshot,
            failed: false,
            logs: Bounded::new(logs).map_err(|_| Error::Record)?,
        },
    )?;
    Ok(Some(Update { previous, current }))
}

fn load(home: &PrivateDir, peer: &Peer) -> Result<Option<State>> {
    let state = read_optional(home, &filename(peer), STATE_LIMIT)?
        .as_deref()
        .map(|bytes| decode::<State>(bytes, STATE_LIMIT))
        .transpose()?;
    Ok(state.filter(|state| state.key == peer.signing_key))
}

fn save(home: &PrivateDir, peer: &Peer, state: &State) -> Result<()> {
    home.replace(&filename(peer), &encode(state, STATE_LIMIT)?)?;
    Ok(())
}

fn filename(peer: &Peer) -> String {
    format!("collected-{}.json", peer.name)
}

#[cfg(test)]
mod tests {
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
                     [peers.transport]\ntransport = 'ssh'\naccess = 'build-export'\njumps = []\n"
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
}
