use std::collections::BTreeSet;

use fleet_store::private::PrivateDir;
use fleet_types::{Bounded, Handoff, HandoffRight, Label, LaneId, ScopePath, Version};
use serde::Deserialize;

use crate::{read_optional, Error, Result};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(rename = "schema")]
    _schema: Version,
    pub inbox: LaneId,
    peers: Bounded<PeerLimit, 64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PeerLimit {
    host: Label,
    rights: Bounded<HandoffRight, 3>,
    paths: Bounded<ScopePath, 64>,
    branches: Bounded<ScopePath, 32>,
}

impl Policy {
    pub fn load(home: &PrivateDir) -> Result<Self> {
        let bytes = read_optional(home, "handoff-policy.toml", 32 * 1024)?.ok_or(Error::Scope)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| Error::Scope)?;
        let policy: Self = toml::from_str(text).map_err(|_| Error::Scope)?;
        let mut names = BTreeSet::new();
        if policy.peers.iter().any(|peer| {
            !names.insert(&peer.host)
                || peer
                    .branches
                    .iter()
                    .any(|branch| !super::branch_name(branch.as_str()))
        }) {
            return Err(Error::Scope);
        }
        Ok(policy)
    }

    pub(super) fn check(&self, offer: &Handoff) -> Result<()> {
        let policy = self
            .peers
            .iter()
            .find(|peer| peer.host == offer.from_host)
            .ok_or(Error::Scope)?;
        if !offer
            .rights
            .iter()
            .all(|right| policy.rights.contains(right))
            || !offer
                .scope
                .paths
                .iter()
                .all(|path| under(path, &policy.paths))
            || !offer
                .scope
                .branches
                .iter()
                .all(|branch| under(branch, &policy.branches))
        {
            return Err(Error::Scope);
        }
        Ok(())
    }
}

fn under(value: &ScopePath, roots: &[ScopePath]) -> bool {
    roots.iter().any(|root| {
        value.as_str() == root.as_str()
            || value
                .as_str()
                .strip_prefix(root.as_str())
                .is_some_and(|suffix| suffix.starts_with('/'))
    })
}
