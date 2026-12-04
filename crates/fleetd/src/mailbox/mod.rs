pub mod delivery;
pub mod thread;

use std::io::{self, Read};
use std::path::Path;

use fleet_store::{private::PrivateDir, MailboxLimits};

#[derive(Debug, thiserror::Error)]
pub enum LimitsError {
    #[error("could not open mailbox settings")]
    Read(#[from] io::Error),
    #[error("invalid mailbox settings")]
    Invalid,
}

pub fn limits(root: &Path) -> Result<MailboxLimits, LimitsError> {
    let file = match PrivateDir::open(root)?.open_file("mailbox.toml") {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(MailboxLimits::default())
        }
        Err(error) => return Err(error.into()),
    };
    let mut data = String::new();
    file.take(8193).read_to_string(&mut data)?;
    if data.len() > 8192 {
        return Err(LimitsError::Invalid);
    }
    toml::from_str(&data).map_err(|_| LimitsError::Invalid)
}
