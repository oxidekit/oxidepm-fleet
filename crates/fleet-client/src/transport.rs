use std::path::{Path, PathBuf};
use std::process::Stdio;

use futures_util::{stream, StreamExt};
use reqwest::{header::HeaderValue, Url};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::header::SEC_WEBSOCKET_PROTOCOL, protocol::WebSocketConfig,
    Message,
};

use crate::{Error, Events, Result, Snapshot, Source, DEADLINE, MAX_BODY, PROTOCOL};

pub struct HttpSource {
    origin: Url,
    client: reqwest::Client,
    key: HeaderValue,
}

impl HttpSource {
    /// The current adapter uses the same key for reads and writes.
    pub fn live(origin: &str, _key_file: &Path) -> Result<Self> {
        endpoint(origin)?;
        Err(Error::LiveDisabled)
    }

    #[cfg(test)]
    pub(crate) fn fixture(origin: &str, key_file: &Path) -> Result<Self> {
        let origin = endpoint(origin)?;
        let key = private_key(key_file)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(DEADLINE)
            .build()
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            origin,
            client,
            key,
        })
    }
}

fn endpoint(origin: &str) -> Result<Url> {
    let authority = origin.strip_prefix("http://").ok_or(Error::Endpoint)?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if authority != "127.0.0.1"
        && !authority.strip_prefix("127.0.0.1:").is_some_and(|port| {
            !port.is_empty()
                && port.bytes().all(|byte| byte.is_ascii_digit())
                && port.parse::<u16>().is_ok_and(|port| port != 0)
        })
    {
        return Err(Error::Endpoint);
    }
    let url = Url::parse(origin).map_err(|_| Error::Endpoint)?;
    Ok(url)
}

#[cfg(test)]
fn private_key(path: &Path) -> Result<HeaderValue> {
    use rustix::{fs::OFlags, process::geteuid};
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .map_err(|_| Error::Key)?;
    let meta = file.metadata().map_err(|_| Error::Key)?;
    if !meta.is_file()
        || meta.mode() & 0o7777 != 0o600
        || meta.uid() != geteuid().as_raw()
        || meta.nlink() != 1
        || meta.len() > 513
    {
        return Err(Error::Key);
    }
    let mut bytes = Vec::new();
    file.take(514)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Key)?;
    let key = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    if key.is_empty()
        || key.len() > 512
        || !key
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(b))
    {
        return Err(Error::Key);
    }
    let mut header = HeaderValue::from_bytes(key).map_err(|_| Error::Key)?;
    header.set_sensitive(true);
    Ok(header)
}

impl Source for HttpSource {
    async fn snapshot(&self) -> Result<Snapshot> {
        let url = self
            .origin
            .join("/api/lanes")
            .map_err(|_| Error::Endpoint)?;
        let mut response = self
            .client
            .get(url)
            .header("X-API-Key", self.key.clone())
            .send()
            .await
            .map_err(|_| Error::Unavailable)?
            .error_for_status()
            .map_err(|_| Error::Unavailable)?;
        if !response.status().is_success() {
            return Err(Error::Unavailable);
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_BODY as u64)
        {
            return Err(Error::TooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Unavailable)? {
            if bytes.len() + chunk.len() > MAX_BODY {
                return Err(Error::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        Snapshot::from_http(&bytes)
    }

    async fn events(&self) -> Result<Option<Events>> {
        tokio::time::timeout(DEADLINE, self.subscribe())
            .await
            .map_err(|_| Error::Unavailable)?
    }
}

impl HttpSource {
    async fn subscribe(&self) -> Result<Option<Events>> {
        let mut url = self.origin.join("/ws").map_err(|_| Error::Endpoint)?;
        url.set_scheme("ws").map_err(|_| Error::Endpoint)?;
        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|_| Error::Invalid)?;
        let key = self.key.to_str().map_err(|_| Error::Key)?;
        let mut protocols = HeaderValue::from_str(&format!("{PROTOCOL}, oxidepm-key.{key}"))
            .map_err(|_| Error::Key)?;
        protocols.set_sensitive(true);
        request
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL, protocols);
        let config = WebSocketConfig::default()
            .max_message_size(Some(64 * 1024))
            .max_frame_size(Some(64 * 1024));
        let (mut socket, response) =
            tokio_tungstenite::connect_async_with_config(request, Some(config), true)
                .await
                .map_err(|_| Error::Unavailable)?;
        if response
            .headers()
            .get(SEC_WEBSOCKET_PROTOCOL)
            .and_then(|value| value.to_str().ok())
            != Some(PROTOCOL)
        {
            return Err(Error::Invalid);
        }
        let Some(Ok(Message::Text(hello))) = socket.next().await else {
            return Err(Error::Invalid);
        };
        let hello: serde_json::Value = serde_json::from_str(&hello).map_err(|_| Error::Invalid)?;
        if hello["type"] != "hello" || hello["protocol"] != PROTOCOL {
            return Err(Error::Invalid);
        }
        let events = stream::unfold(socket, |mut socket| async {
            while let Some(message) = socket.next().await {
                match message {
                    Ok(Message::Text(text)) => {
                        return Some((
                            serde_json::from_str(&text).map_err(|_| Error::Invalid),
                            socket,
                        ))
                    }
                    Ok(Message::Close(_)) => break,
                    Ok(_) => (),
                    Err(_) => return Some((Err(Error::Unavailable), socket)),
                }
            }
            None
        });
        Ok(Some(Box::pin(events)))
    }
}

pub struct CliSource {
    executable: PathBuf,
    home: PathBuf,
    oxidepm_home: PathBuf,
}

impl CliSource {
    pub fn live() -> Result<Self> {
        Err(Error::LiveDisabled)
    }

    #[cfg(test)]
    pub(crate) fn fixture(executable: PathBuf, home: PathBuf, oxidepm_home: PathBuf) -> Self {
        Self {
            executable,
            home,
            oxidepm_home,
        }
    }

    async fn read(&self) -> Result<Snapshot> {
        let mut child = Command::new(&self.executable)
            .args(["web", "lanes", "--json"])
            .env_clear()
            .env("HOME", &self.home)
            .env("OXIDEPM_HOME", &self.oxidepm_home)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .ok_or(Error::Unavailable)?
            .take(MAX_BODY as u64 + 1)
            .read_to_end(&mut output)
            .await
            .map_err(|_| Error::Unavailable)?;
        if output.len() > MAX_BODY {
            return Err(Error::TooLarge);
        }
        if !child
            .wait()
            .await
            .map_err(|_| Error::Unavailable)?
            .success()
        {
            return Err(Error::Unavailable);
        }
        Snapshot::from_cli(&output)
    }
}

impl Source for CliSource {
    async fn snapshot(&self) -> Result<Snapshot> {
        tokio::time::timeout(DEADLINE, self.read())
            .await
            .map_err(|_| Error::Unavailable)?
    }

    async fn events(&self) -> Result<Option<Events>> {
        Ok(None)
    }
}
