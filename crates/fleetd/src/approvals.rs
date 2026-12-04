use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fleet_store::{private::PrivateDir, HandoffRecord};
use fleet_types::Handoff;
use rustix::{net::sockopt::socket_peercred, process::geteuid};
use serde::Deserialize;
use serde_json::{json, Value};

const KIND: &str = "fleet.handoff";
const ACTOR: &str = "human:fleet-handoff";
const PROTOCOL: u32 = 2;
const MAX_REPLY: u64 = 16 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ApprovalError {
    #[error("the local approval inbox is unavailable")]
    Unavailable,
    #[error("the approval inbox did not authorize this hand-off")]
    Refused,
}

pub struct ApprovalInbox {
    socket: PathBuf,
}

impl ApprovalInbox {
    pub fn open(root: &Path) -> Result<Self, ApprovalError> {
        let home = PrivateDir::open(root).map_err(|_| ApprovalError::Unavailable)?;
        let socket = home.path().join("daemon.sock");
        let meta = fs::symlink_metadata(&socket).map_err(|_| ApprovalError::Unavailable)?;
        if !meta.file_type().is_socket()
            || meta.mode() & 0o7777 != 0o600
            || meta.uid() != geteuid().as_raw()
        {
            return Err(ApprovalError::Unavailable);
        }
        Ok(Self { socket })
    }

    pub fn request(
        &self,
        record: &HandoffRecord,
        offer: &Handoff,
    ) -> Result<String, ApprovalError> {
        let binding = Binding::new(record, offer);
        let row = self.call(json!({
            "type": "approval.request",
            "kind": KIND,
            "subject": binding.subject,
            "subject_sha256": binding.digest,
            "purpose": "Grant the rights and scope shown by Fleet for the matching hand-off digest."
        }))?;
        binding.check(&row, None)?;
        if row.state != State::Pending || row.decider.is_some() {
            return Err(ApprovalError::Refused);
        }
        Ok(row.id)
    }

    pub fn claim(
        &self,
        record: &HandoffRecord,
        offer: &Handoff,
        id: &str,
    ) -> Result<(), ApprovalError> {
        let binding = Binding::new(record, offer);
        let row = self.call(json!({"type": "approval.show", "id": id}))?;
        binding.check(&row, Some(id))?;
        if !human_decision(&row) {
            return Err(ApprovalError::Refused);
        }
        if row.state == State::Consumed {
            // Retry when the inbox already recorded the claim before Fleet committed the grant.
            return Ok(());
        }
        if row.state != State::Approved {
            return Err(ApprovalError::Refused);
        }
        let consumed = self.call(json!({
            "type": "approval.consume",
            "id": id,
            "kind": KIND,
            "subject": binding.subject,
            "subject_sha256": binding.digest,
        }))?;
        binding.check(&consumed, Some(id))?;
        if consumed.state != State::Consumed || !human_decision(&consumed) {
            return Err(ApprovalError::Refused);
        }
        Ok(())
    }

    fn call(&self, request: Value) -> Result<Approval, ApprovalError> {
        let reply = self
            .exchange(request)
            .map_err(|_| ApprovalError::Unavailable)?;
        if reply.protocol != PROTOCOL || reply.request_id != "fleet-handoff" || reply.more {
            return Err(ApprovalError::Unavailable);
        }
        let Response::Approval { approval } = reply.response else {
            return Err(ApprovalError::Refused);
        };
        Ok(*approval)
    }

    fn exchange(&self, request: Value) -> io::Result<Reply> {
        let mut socket = UnixStream::connect(&self.socket)?;
        if socket_peercred(&socket)?.uid != geteuid() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let timeout = Some(Duration::from_secs(3));
        socket.set_read_timeout(timeout)?;
        socket.set_write_timeout(timeout)?;
        let envelope = json!({
            "protocol": PROTOCOL,
            "request_id": "fleet-handoff",
            "actor": ACTOR,
            "request": request,
        });
        serde_json::to_writer(&mut socket, &envelope)?;
        socket.write_all(b"\n")?;
        let mut bytes = Vec::new();
        BufReader::new(socket.take(MAX_REPLY + 1)).read_until(b'\n', &mut bytes)?;
        if bytes.len() > MAX_REPLY as usize || !bytes.ends_with(b"\n") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }
}

struct Binding {
    subject: String,
    digest: String,
}

impl Binding {
    fn new(record: &HandoffRecord, offer: &Handoff) -> Self {
        Self {
            subject: format!(
                "Hand-off {} from {} to {} ({})",
                offer.task, offer.from_host, offer.to_host, record.nonce
            ),
            digest: record.digest.to_string(),
        }
    }

    fn check(&self, row: &Approval, id: Option<&str>) -> Result<(), ApprovalError> {
        if !row
            .id
            .strip_prefix("apr_")
            .is_some_and(|id| id.parse::<fleet_types::Hex<16>>().is_ok())
            || id.is_some_and(|id| id != row.id)
            || row.kind != KIND
            || row.subject != self.subject
            || row.subject_sha256.as_deref() != Some(self.digest.as_str())
            || row.requester != ACTOR
            || row.requester_via != "main"
            || row.handler.is_some()
            || row.payload.is_some()
        {
            return Err(ApprovalError::Refused);
        }
        Ok(())
    }
}

fn human_decision(row: &Approval) -> bool {
    row.decider
        .as_deref()
        .and_then(|decider| decider.strip_prefix("human:"))
        .is_some_and(|label| !label.is_empty())
}

#[derive(Deserialize)]
struct Reply {
    protocol: u32,
    request_id: String,
    response: Response,
    #[serde(default)]
    more: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Response {
    Approval {
        approval: Box<Approval>,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct Approval {
    id: String,
    kind: String,
    subject: String,
    subject_sha256: Option<String>,
    requester: String,
    requester_via: String,
    decider: Option<String>,
    handler: Option<String>,
    payload: Option<String>,
    state: State,
}

#[derive(PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Pending,
    Approved,
    Consumed,
    #[serde(other)]
    Other,
}
