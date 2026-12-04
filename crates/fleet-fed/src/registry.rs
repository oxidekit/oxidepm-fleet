use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::str;

use fleet_store::private::PrivateDir;
use fleet_types::{Bounded, Label, Version};
use serde::{Deserialize, Serialize};

use crate::sign::{valid_public_key, PublicKey};
use crate::{read_optional, Error, Result};

const INVENTORY: &str = "hosts.toml";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub schema: Version,
    pub local: Label,
    peers: Bounded<Peer, 64>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Peer {
    pub name: Label,
    pub signing_key: PublicKey,
    pub transport: Transport,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "transport", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Transport {
    Ssh {
        access: Label,
        jumps: Bounded<Label, 8>,
    },
    Mesh {
        address: SocketAddr,
    },
}

impl Registry {
    pub fn load(home: &PrivateDir) -> Result<Self> {
        let bytes = read_optional(home, INVENTORY, 32 * 1024)?.ok_or(Error::Inventory)?;
        let input = str::from_utf8(&bytes).map_err(|_| Error::Inventory)?;
        let registry: Self = toml::from_str(input).map_err(|_| Error::Inventory)?;
        registry.validate()?;
        Ok(registry)
    }

    pub fn peers(&self) -> &[Peer] {
        &self.peers
    }

    pub fn peer(&self, name: &Label) -> Result<&Peer> {
        self.peers
            .iter()
            .find(|peer| peer.name == *name)
            .ok_or(Error::UnknownPeer)
    }

    fn validate(&self) -> Result<()> {
        let mut names = BTreeSet::from([&self.local]);
        let mut keys = BTreeSet::new();
        for peer in self.peers() {
            if !names.insert(&peer.name)
                || !keys.insert(peer.signing_key)
                || !valid_public_key(&peer.signing_key)
            {
                return Err(Error::Inventory);
            }
            if let Transport::Ssh { access, jumps } = &peer.transport {
                let mut aliases = BTreeSet::new();
                for alias in std::iter::once(access).chain(jumps.iter()) {
                    let name = alias.as_str().as_bytes();
                    if !name[0].is_ascii_alphanumeric() || !aliases.insert(alias) {
                        return Err(Error::Inventory);
                    }
                }
            }
        }
        Ok(())
    }
}
