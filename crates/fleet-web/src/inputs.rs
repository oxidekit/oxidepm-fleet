use std::io::{self, Read};

use fleet_store::private::PrivateDir;

const INPUT_LIMIT: u64 = 256 * 1024;

pub(crate) fn read_file(home: &PrivateDir, name: &str) -> io::Result<Option<Vec<u8>>> {
    let file = match home.open_file(name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(INPUT_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > INPUT_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Fleet web input is too large",
        ));
    }
    Ok(Some(bytes))
}
