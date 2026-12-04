use std::io::{self, Read};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use fleet_store::private::PrivateDir;
use fleet_types::Hex;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::{Error, Result};

const KEY_FILE: &str = "host-signing.key";

pub struct HostKey(SigningKey);

pub type PublicKey = Hex<32>;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signed<T> {
    pub payload: T,
    pub signature: Hex<64>,
}

impl HostKey {
    pub fn initialize(home: &PrivateDir) -> Result<Self> {
        let _lock = home.lock(".host-key.lock")?;
        match Self::load(home) {
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
                let mut seed = Zeroizing::new([0; 32]);
                getrandom::fill(seed.as_mut()).map_err(|_| Error::Random)?;
                home.replace(KEY_FILE, seed.as_ref())?;
                Ok(Self(SigningKey::from_bytes(&seed)))
            }
            result => result,
        }
    }

    pub fn load(home: &PrivateDir) -> Result<Self> {
        let mut file = home.open_file(KEY_FILE)?;
        let mut seed = Zeroizing::new([0; 32]);
        file.read_exact(seed.as_mut()).map_err(|_| Error::Key)?;
        if file.read(&mut [0])? != 0 {
            return Err(Error::Key);
        }
        Ok(Self(SigningKey::from_bytes(&seed)))
    }

    pub fn public_key(&self) -> PublicKey {
        Hex::new(self.0.verifying_key().to_bytes())
    }

    pub(crate) fn sign<T: Serialize>(&self, domain: &[u8], payload: T) -> Result<Signed<T>> {
        let message = signing_bytes(domain, &payload)?;
        Ok(Signed {
            payload,
            signature: Hex::new(self.0.sign(&message).to_bytes()),
        })
    }
}

impl<T: Serialize> Signed<T> {
    pub(crate) fn verify(&self, domain: &[u8], key: &PublicKey) -> Result<()> {
        let key = VerifyingKey::from_bytes(key.as_bytes()).map_err(|_| Error::Key)?;
        let signature = Signature::from_bytes(self.signature.as_bytes());
        key.verify_strict(&signing_bytes(domain, &self.payload)?, &signature)
            .map_err(|_| Error::Signature)
    }
}

pub(crate) fn valid_public_key(key: &PublicKey) -> bool {
    VerifyingKey::from_bytes(key.as_bytes()).is_ok_and(|key| !key.is_weak())
}

fn signing_bytes(domain: &[u8], payload: &impl Serialize) -> Result<Vec<u8>> {
    let mut bytes = domain.to_vec();
    bytes.push(0);
    serde_json::to_writer(&mut bytes, payload).map_err(|_| Error::Record)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_are_bound_to_the_payload_and_domain() {
        let key = HostKey(SigningKey::from_bytes(&[4; 32]));
        let status = b"status";
        let other = b"other";
        let signed = key.sign(status, 1u8).unwrap();
        assert!(signed.verify(status, &key.public_key()).is_ok());
        assert!(signed.verify(other, &key.public_key()).is_err());
        let changed = Signed {
            payload: 2u8,
            signature: signed.signature,
        };
        assert!(changed.verify(status, &key.public_key()).is_err());
    }
}
