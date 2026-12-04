use std::path::Path;

use fleet_store::private::PrivateDir;
use fleet_types::{reject_secret_like, AuditHash, IdentityResult, Label, MaskedLabel, Version};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{read_bytes, read_json, replace_json, PresenceError, Rejection, FILE_LIMIT};

const SALT: &str = ".salt";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IdentityReport {
    pub result: IdentityResult,
    pub checked_at: u64,
    pub masked_label: MaskedLabel,
    pub identity_mismatch: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Expectation {
    schema: Version,
    masked: MaskedLabel,
    comparison: AuditHash,
}

pub struct IdentityBook {
    directory: PrivateDir,
    salt: [u8; 32],
}

impl IdentityBook {
    pub fn open(root: &Path) -> Result<Self, PresenceError> {
        let home = PrivateDir::create(root)?;
        let directory = PrivateDir::create(&home.path().join("identity"))?;
        let _lock = directory.lock(".identity.lock")?;
        let salt = match read_bytes(&directory, SALT, 32) {
            Ok(salt) => salt.try_into().map_err(|_| PresenceError::Identity)?,
            Err(Rejection::Missing) => {
                let mut salt = [0; 32];
                getrandom::fill(&mut salt).map_err(|_| PresenceError::Random)?;
                directory.replace(SALT, &salt)?;
                salt
            }
            Err(_) => return Err(PresenceError::Identity),
        };
        Ok(Self { directory, salt })
    }

    pub fn enroll(&self, account: &Label, address: &str) -> Result<(), PresenceError> {
        let address = parse(address).ok_or(PresenceError::Identity)?;
        let masked = address.mask()?;
        let expectation = Expectation {
            schema: Version,
            masked,
            comparison: address.compare_value(&self.salt, account),
        };
        let _lock = self.directory.lock(".identity.lock")?;
        replace_json(
            &self.directory,
            &format!("{account}.json"),
            &expectation,
            FILE_LIMIT,
        )
    }

    pub fn check(
        &self,
        account: &Label,
        address: Option<&str>,
        checked_at: u64,
    ) -> Result<IdentityReport, PresenceError> {
        let expectation =
            match read_json::<Expectation>(&self.directory, &format!("{account}.json"), FILE_LIMIT)
            {
                Ok(value) => Some(value),
                Err(Rejection::Missing) => None,
                Err(_) => return Err(PresenceError::Identity),
            };
        let result = match (expectation.as_ref(), address.and_then(parse)) {
            (Some(expected), Some(observed)) => {
                if expected.comparison == observed.compare_value(&self.salt, account) {
                    IdentityResult::Match
                } else {
                    IdentityResult::Mismatch
                }
            }
            _ => IdentityResult::Unknown,
        };
        Ok(IdentityReport {
            result,
            checked_at,
            masked_label: expectation.map_or_else(MaskedLabel::unknown, |value| value.masked),
            identity_mismatch: result == IdentityResult::Mismatch,
        })
    }
}

// The raw address is borrowed for one comparison. This type has no formatting or serialization.
struct Address<'a> {
    local: &'a str,
    domain: &'a str,
    suffix: &'a str,
}

impl Address<'_> {
    fn mask(&self) -> Result<MaskedLabel, PresenceError> {
        MaskedLabel::try_from(format!(
            "{}***@{}***.{}",
            self.local.as_bytes()[0].to_ascii_lowercase() as char,
            self.domain.as_bytes()[0].to_ascii_lowercase() as char,
            self.suffix.to_ascii_lowercase()
        ))
        .map_err(|_| PresenceError::Identity)
    }

    fn compare_value(&self, salt: &[u8; 32], account: &Label) -> AuditHash {
        let mut hasher = Sha256::new();
        hasher.update(b"fleet-identity-v1\0");
        hasher.update(salt);
        hasher.update(account.as_str());
        hasher.update(b"\0");
        hasher.update(self.local);
        hasher.update(b"@");
        hasher.update(self.domain.to_ascii_lowercase());
        AuditHash::new(hasher.finalize().into())
    }
}

fn parse(value: &str) -> Option<Address<'_>> {
    if value.len() > 254 {
        return None;
    }
    let (local, domain) = value.split_once('@')?;
    let (_, suffix) = domain.rsplit_once('.')?;
    if local.len() > 64
        || !local
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !local
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
        || local.ends_with('.')
        || local.contains("..")
        || reject_secret_like(local).is_err()
        || !valid_suffix(suffix)
        || !domain.split('.').all(valid_domain_label)
    {
        return None;
    }
    Some(Address {
        local,
        domain,
        suffix,
    })
}

fn valid_domain_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

fn valid_suffix(suffix: &str) -> bool {
    (2..=12).contains(&suffix.len()) && suffix.bytes().all(|byte| byte.is_ascii_alphabetic())
}

impl IdentityBook {
    fn open_existing(root: &Path) -> Result<Option<Self>, PresenceError> {
        let directory = match PrivateDir::open(&root.join("identity")) {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let salt = read_bytes(&directory, SALT, 32)
            .map_err(|_| PresenceError::Identity)?
            .try_into()
            .map_err(|_| PresenceError::Identity)?;
        Ok(Some(Self { directory, salt }))
    }

    fn record_report(
        root: &Path,
        account: &Label,
        report: &IdentityReport,
    ) -> Result<(), PresenceError> {
        let directory = PrivateDir::create(&root.join("identity-results"))?;
        let _lock = directory.lock(".results.lock")?;
        if Self::report(root, account)?.is_some_and(|value| value.checked_at > report.checked_at) {
            return Ok(());
        }
        replace_json(&directory, &format!("{account}.json"), report, FILE_LIMIT)
    }

    pub(super) fn report(
        root: &Path,
        account: &Label,
    ) -> Result<Option<IdentityReport>, PresenceError> {
        let directory = match PrivateDir::open(&root.join("identity-results")) {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        match read_json(&directory, &format!("{account}.json"), FILE_LIMIT) {
            Ok(report) => Ok(Some(report)),
            Err(Rejection::Missing) => Ok(None),
            Err(_) => Err(PresenceError::Identity),
        }
    }
}

pub fn check_fixture_identity(
    root: &Path,
    account: &Label,
    file: &Path,
    pointer: &str,
    now: u64,
    record: bool,
) -> Result<IdentityResult, PresenceError> {
    let directory = PrivateDir::open(&root.join("identity-fixtures"))?;
    if !pointer.starts_with('/')
        || pointer.len() > 512
        || file
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .as_deref()
            != Some(directory.path())
    {
        return Err(PresenceError::Identity);
    }
    let name = file
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or(PresenceError::Identity)?;
    let data: serde_json::Value =
        read_json(&directory, name, FILE_LIMIT).map_err(|_| PresenceError::Identity)?;
    let address = data.pointer(pointer).and_then(serde_json::Value::as_str);
    let report = match IdentityBook::open_existing(root)? {
        Some(book) => book.check(account, address, now)?,
        None => IdentityReport {
            result: IdentityResult::Unknown,
            checked_at: now,
            masked_label: MaskedLabel::unknown(),
            identity_mismatch: false,
        },
    };
    if record {
        IdentityBook::record_report(root, account, &report)?;
    }
    Ok(report.result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_mask_removes_the_address() {
        for (input, expected) in [
            ("Nora+work@Example.Invalid", "n***@e***.invalid"),
            ("a@b.example", "a***@b***.example"),
        ] {
            assert_eq!(parse(input).unwrap().mask().unwrap().as_str(), expected);
        }
        for invalid in [
            "",
            "user",
            "a@@example.invalid",
            "\"a\"@example.invalid",
            "é@example.invalid",
        ] {
            assert!(parse(invalid).is_none());
        }
    }
}
