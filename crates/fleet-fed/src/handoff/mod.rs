mod policy;

pub use policy::Policy;

use fleet_store::HandoffRecord;
use fleet_types::{AuditHash, Handoff, HandoffRight, HandoffScope, Hex, Label, Version};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::registry::Registry;
use crate::sign::{HostKey, Signed};
use crate::{decode, encode, Error, Result};

const DOMAIN: &[u8] = b"oxidepm-fleet-handoff-v1";
pub const MAX_OFFER: usize = 4096;
pub const MAX_LIFETIME: u64 = 3600;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub issued_at: u64,
    pub handoff: Handoff,
}

pub type SignedOffer = Signed<Offer>;

pub fn issue(
    registry: &Registry,
    key: &HostKey,
    task: Label,
    to: Label,
    scope: HandoffScope,
    rights: fleet_types::Bounded<HandoffRight, 3>,
    window: (u64, u64),
) -> Result<SignedOffer> {
    registry.peer(&to)?;
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).map_err(|_| Error::Random)?;
    let (issued_at, expires_at) = window;
    let offer = Offer {
        issued_at,
        handoff: Handoff {
            schema: Version,
            task,
            from_host: registry.local.clone(),
            to_host: to,
            scope,
            rights,
            expires_at,
            nonce: Hex::new(nonce),
        },
    };
    offer.validate(issued_at)?;
    let envelope = key.sign(DOMAIN, offer)?;
    encode(&envelope, MAX_OFFER)?;
    Ok(envelope)
}

pub fn verify(bytes: &[u8], registry: &Registry, policy: &Policy, now: u64) -> Result<SignedOffer> {
    let signed: SignedOffer = decode(bytes, MAX_OFFER)?;
    let offer = &signed.payload;
    let envelope = &offer.handoff;
    let peer = registry.peer(&envelope.from_host)?;
    signed.verify(DOMAIN, &peer.signing_key)?;
    if envelope.to_host != registry.local {
        return Err(Error::Host);
    }
    offer.validate(now)?;
    policy.check(envelope)?;
    Ok(signed)
}

pub fn record(offer: &SignedOffer, peer: Label) -> Result<HandoffRecord> {
    let envelope = encode(offer, MAX_OFFER)?;
    let digest = AuditHash::new(Sha256::digest(&envelope).into());
    Ok(HandoffRecord {
        nonce: offer.payload.handoff.nonce,
        peer,
        expires_at: offer.payload.handoff.expires_at,
        digest,
        envelope,
    })
}

impl Offer {
    fn validate(&self, now: u64) -> Result<()> {
        let handoff = &self.handoff;
        if now < self.issued_at
            || handoff.expires_at <= now
            || handoff.expires_at > self.issued_at.saturating_add(MAX_LIFETIME)
        {
            return Err(Error::Time);
        }
        let rights = &handoff.rights;
        let scope = &handoff.scope;
        if rights.is_empty()
            || rights
                .iter()
                .enumerate()
                .any(|(i, right)| rights[..i].contains(right))
            || scope
                .paths
                .iter()
                .enumerate()
                .any(|(i, path)| scope.paths[..i].contains(path))
            || scope
                .branches
                .iter()
                .enumerate()
                .any(|(i, branch)| scope.branches[..i].contains(branch))
            || scope
                .branches
                .iter()
                .any(|branch| !branch_name(branch.as_str()))
            || rights.contains(&HandoffRight::WorkInOwnBranch)
                && (scope.paths.is_empty() || scope.branches.is_empty())
        {
            return Err(Error::Scope);
        }
        Ok(())
    }
}

fn branch_name(name: &str) -> bool {
    name != "HEAD"
        && !name.starts_with('-')
        && !name.starts_with("refs/")
        && !name.contains("..")
        && !name.ends_with('.')
        && name
            .split('/')
            .all(|part| !part.starts_with('.') && !part.ends_with(".lock"))
}
