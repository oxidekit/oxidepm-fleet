use std::io::{self, Read};

use base64::{engine::general_purpose::STANDARD, Engine};
use fleet_store::private::PrivateDir;
use hyper::header::{HeaderMap, AUTHORIZATION};
use subtle::ConstantTimeEq;

pub const KEY_FILE: &str = "web.key";
const KEY_LEN: usize = 64;

pub(crate) struct Key([u8; KEY_LEN]);

impl Key {
    pub(crate) fn load_or_create(home: &PrivateDir) -> io::Result<Self> {
        let _lock = home.lock(".web-key.lock")?;
        let mut bytes = Vec::new();
        match home.open_file(KEY_FILE) {
            Ok(file) => {
                file.take((KEY_LEN + 2) as u64).read_to_end(&mut bytes)?;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut random = [0; KEY_LEN / 2];
                getrandom::fill(&mut random).map_err(io::Error::other)?;
                bytes = hex::encode(random).into_bytes();
                bytes.push(b'\n');
                home.replace(KEY_FILE, &bytes)?;
            }
            Err(error) => return Err(error),
        }

        let bytes = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
        let key = bytes.try_into().map_err(|_| invalid_key())?;
        if !bytes
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(invalid_key());
        }
        Ok(Self(key))
    }

    pub(crate) fn accepts(&self, headers: &HeaderMap) -> bool {
        let mut auth = headers.get_all(AUTHORIZATION).iter();
        let Some(value) = auth.next().and_then(|value| value.to_str().ok()) else {
            return false;
        };
        if auth.next().is_some() {
            return false;
        }
        let Some((scheme, proof)) = value.split_once(' ') else {
            return false;
        };
        if scheme.eq_ignore_ascii_case("Bearer") {
            return self.matches(proof.as_bytes());
        }
        if scheme.eq_ignore_ascii_case("Basic") {
            let mut decoded = [0; 3 + 3 + KEY_LEN];
            return STANDARD
                .decode_slice(proof, &mut decoded)
                .ok()
                .and_then(|len| decoded[..len].strip_prefix(b"fleet:"))
                .is_some_and(|password| self.matches(password));
        }
        false
    }

    fn matches(&self, candidate: &[u8]) -> bool {
        bool::from(self.0.ct_eq(candidate))
    }
}

fn invalid_key() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Fleet web key has an invalid format",
    )
}
