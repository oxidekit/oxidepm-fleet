use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;

use fleet_store::private::PrivateDir;
use serde::Deserialize;

use crate::inputs::read_file;

const DEFAULT_LISTEN: SocketAddr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 9620));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    listen: Option<SocketAddr>,
}

pub fn configured_address(root: &Path, requested: Option<SocketAddr>) -> io::Result<SocketAddr> {
    if let Some(address) = requested {
        validate_address(address)?;
    }
    let saved = match PrivateDir::open(root) {
        Ok(home) => read_file(&home, "web.toml")?
            .as_deref()
            .map(parse)
            .transpose()?
            .flatten(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    Ok(requested.or(saved).unwrap_or(DEFAULT_LISTEN))
}

fn parse(bytes: &[u8]) -> io::Result<Option<SocketAddr>> {
    let parsed = std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| toml::from_str::<Config>(text).ok())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Fleet web configuration",
            )
        })?;
    if let Some(address) = parsed.listen {
        validate_address(address)?;
    }
    Ok(parsed.listen)
}

pub(crate) fn validate_address(address: SocketAddr) -> io::Result<()> {
    if address.ip() != Ipv4Addr::LOCALHOST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Fleet web listens on 127.0.0.1 only",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn reads_the_saved_loopback_port_and_accepts_a_local_override() {
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let path = dir.path();
        assert_eq!(configured_address(path, None).unwrap(), DEFAULT_LISTEN);
        let home = PrivateDir::open(path).unwrap();
        home.replace("web.toml", b"listen = \"127.0.0.1:9876\"\n")
            .unwrap();
        assert_eq!(configured_address(path, None).unwrap().port(), 9876);
        assert_eq!(
            configured_address(path, Some("127.0.0.1:0".parse().unwrap()))
                .unwrap()
                .port(),
            0
        );
    }
}
