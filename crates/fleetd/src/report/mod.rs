mod local;
mod recorded;

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;

use fleet_fed::{collector, registry::Registry};
use fleet_store::{private::PrivateDir, Store, StoreError};
use fleet_types::time::{utc_to_the_minute, Rfc3339};
use fleet_types::{Activity, Health, Hex, Text, Version};
use serde::{Serialize, Serializer};
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy)]
pub struct Window {
    since: u64,
    now: u64,
}

impl Window {
    pub fn parse(since: &str, now: u64) -> io::Result<Self> {
        let timestamp = if let Some((value, unit)) = since
            .strip_suffix('h')
            .map(|value| (value, 3600))
            .or_else(|| since.strip_suffix('d').map(|value| (value, 86_400)))
        {
            value
                .parse::<u64>()
                .ok()
                .and_then(|value| value.checked_mul(unit))
                .filter(|duration| (3600..=30 * 86_400).contains(duration))
                .map(|duration| now.saturating_sub(duration))
        } else {
            Rfc3339::parse(since).and_then(|time| u64::try_from(time.unix_seconds()).ok())
        };
        let since = timestamp.filter(|at| *at <= now).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "--since needs an RFC 3339 timestamp or a duration from 1h to 30d",
            )
        })?;
        Ok(Self { since, now })
    }

    fn contains(self, at: u64) -> bool {
        (self.since..=self.now).contains(&at)
    }
}

#[derive(Serialize)]
pub struct Report {
    schema: Version,
    since: u64,
    generated_at: u64,
    sections: Vec<Section>,
}

#[derive(Serialize)]
struct Section {
    title: &'static str,
    claims: Vec<Claim>,
}

#[derive(Serialize)]
struct Claim {
    text: String,
    #[serde(serialize_with = "serialize_evidence")]
    evidence: Option<Evidence>,
}

fn serialize_evidence<S: Serializer>(
    evidence: &Option<Evidence>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    match evidence {
        Some(evidence) => evidence.serialize(serializer),
        None => serializer.serialize_str("no evidence"),
    }
}

#[derive(Clone, Serialize)]
struct Evidence {
    id: String,
    level: Level,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Level {
    Recorded,
    BotProven,
    SignedPeer,
    OperatorRecorded,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Self::Recorded => "recorded",
            Self::BotProven => "bot-proven",
            Self::SignedPeer => "signed peer",
            Self::OperatorRecorded => "operator recorded",
        }
    }
}

impl Evidence {
    fn recorded(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            level: Level::Recorded,
        }
    }
}

impl Section {
    fn new(title: &'static str) -> Self {
        Self {
            title,
            claims: Vec::new(),
        }
    }

    fn add(&mut self, text: impl Into<String>, evidence: Evidence) {
        self.claims.push(Claim {
            text: text.into(),
            evidence: Some(evidence),
        });
    }

    fn missing(&mut self, text: impl Into<String>) {
        self.claims.push(Claim {
            text: text.into(),
            evidence: None,
        });
    }

    fn if_empty(&mut self, text: &'static str) {
        if self.claims.is_empty() {
            self.missing(text);
        }
    }
}

pub fn build(root: &Path, window: Window) -> Result<Report> {
    let home = match PrivateDir::open(root) {
        Ok(home) => Some(home),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let store = match Store::open_read_only(root) {
        Ok(store) => Some(store),
        Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let home = home.as_ref();
    let mut progress = Section::new("Ledger progress");
    let mut merges = Section::new("Merges and gates");
    let mut lanes = Section::new("Lanes by state");
    let mut holds = Section::new("Holds");
    let mut agents = Section::new("Agent mix and quota");
    let mut stuck = Section::new("Stuck lanes");
    let mut loops = Section::new("Merge loops");
    let mut hosts = Section::new("Hosts");
    let mut decisions = Section::new("Owner decisions");
    let mut shutdown = Section::new("Drain and shutdown");

    recorded::ledger(home, window, &mut progress);
    recorded::watch(home, window, &mut merges, &mut loops);
    recorded::decisions(home, window, &mut decisions);
    let (local_active, local_current) =
        local::lanes(store.as_ref(), window.now, &mut lanes, &mut stuck)?;
    local::holds(store.as_ref(), window.now, &mut holds)?;
    local::events(store.as_ref(), root, window, &mut merges, &mut agents)?;
    local::quota(home, window.now, &mut agents)?;

    let (host_active, hosts_current) = host_claims(home, window.now, &mut hosts)?;
    let drain = recorded::drain(home, window.now);
    if let Some(blocker) = local_active.or(host_active) {
        shutdown.add(
            "Shutdown is unsafe while work or processes are active.",
            blocker,
        );
    } else if let Some((recorded::DrainState::Draining, evidence)) = drain {
        shutdown.add(
            "Shutdown is unsafe while the drain is in progress.",
            evidence,
        );
    } else if let Some((recorded::DrainState::Drained, evidence)) =
        drain.filter(|_| local_current && hosts_current)
    {
        shutdown.add(
            "Safe to shut down according to the recorded drain check.",
            evidence,
        );
    } else {
        shutdown.missing("Safe shutdown is unconfirmed. A current drain check and current host and lane records are required.");
    }

    progress.if_empty("Ledger progress is unavailable for this period.");
    merges.if_empty("No merge or gate evidence was recorded in this period.");
    lanes.if_empty("Lane states are unavailable.");
    holds.if_empty("Hold status is unavailable.");
    agents.if_empty("Agent selections and quota readings are unavailable.");
    stuck.if_empty("No stuck lane has current evidence.");
    loops.if_empty("Merge loop status is unavailable.");
    hosts.if_empty("Peer status is unavailable.");
    decisions.if_empty("The recorded owner decision inbox is unavailable.");

    Ok(Report {
        schema: Version,
        since: window.since,
        generated_at: window.now,
        sections: vec![
            progress, merges, lanes, holds, agents, stuck, loops, hosts, decisions, shutdown,
        ],
    })
}

fn host_claims(
    home: Option<&PrivateDir>,
    now: u64,
    section: &mut Section,
) -> Result<(Option<Evidence>, bool)> {
    let Some(home) = home else {
        return Ok((None, false));
    };
    match home.check_file("hosts.toml") {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((None, false)),
        Err(error) => return Err(error.into()),
    }
    let registry = Registry::load(home)?;
    let mut active = None;
    let mut known = true;
    for view in collector::views(home, &registry, now)? {
        let age = view.age_seconds.unwrap_or_default();
        let Some(status) = view.status else {
            known = false;
            section.missing(format!("{} is missing a verified snapshot.", view.host));
            continue;
        };
        let evidence = Evidence {
            id: format!("host:{}:{}", view.host, status.generation),
            level: Level::SignedPeer,
        };
        if view.freshness == collector::Freshness::Stale {
            known = false;
            section.add(
                format!(
                    "{} is stale. Last verified snapshot is {age} seconds old.",
                    view.host
                ),
                evidence,
            );
            continue;
        }
        if status.lanes.running > 0
            || status.surviving_processes > 0
            || status
                .presence
                .iter()
                .any(|row| matches!(row.state, Activity::Busy | Activity::WaitingInput))
        {
            active.get_or_insert_with(|| evidence.clone());
        }
        known &= status.health == Health::Healthy;
        let block = match status.push_blocked {
            Some(true) => "on",
            Some(false) => "off",
            None => "unknown",
        };
        section.add(
            format!(
                "{} is fresh ({age} seconds old), health {}, Guard {}, publication block {block}, {} running, {} waiting, {} held, {} surviving processes.",
                view.host, enum_label(status.health), enum_label(status.guard), status.lanes.running,
                status.lanes.waiting, status.lanes.held, status.surviving_processes,
            ),
            evidence,
        );
    }
    if registry.peers().is_empty() {
        section.add(
            "The inventory contains no peers.",
            Evidence::recorded("hosts:inventory"),
        );
    }
    Ok((active, known))
}

pub fn json(report: &Report, mut out: impl Write) -> Result<()> {
    serde_json::to_writer_pretty(&mut out, report)?;
    writeln!(out)?;
    Ok(())
}

pub fn markdown(report: &Report) -> String {
    let mut out = include_str!("templates/morning.md")
        .replace("{{since}}", &date(report.since))
        .replace("{{until}}", &date(report.generated_at));
    for section in &report.sections {
        writeln!(out, "\n## {}\n", section.title).unwrap();
        for claim in &section.claims {
            let mut line = String::new();
            for ch in claim.text.chars() {
                match ch {
                    '&' => line.push_str("&amp;"),
                    '<' => line.push_str("&lt;"),
                    '>' => line.push_str("&gt;"),
                    '\\' | '[' | ']' | '*' | '_' | '`' | '~' => {
                        line.push('\\');
                        line.push(ch);
                    }
                    _ => line.push(ch),
                }
            }
            let mark = claim.evidence.as_ref().map_or_else(
                || "no evidence".to_owned(),
                |evidence| format!("{} `{}`", evidence.level.label(), evidence.id),
            );
            writeln!(out, "- {line} ({mark})").unwrap();
        }
    }
    out
}

fn enum_label(value: impl Serialize) -> String {
    let value = serde_json::to_value(value).expect("serializable enum");
    value
        .as_str()
        .expect("string enum")
        .replace(['-', '_'], " ")
}

fn public_text(value: &str) -> String {
    if fleet_types::reject_secret_like(value).is_err() {
        return "[unavailable]".to_owned();
    }
    let clean = fleet_types::strip_terminal_input(value);
    if fleet_types::reject_secret_like(&clean).is_err() {
        return "[unavailable]".to_owned();
    }
    let truncated = &clean[..clean.floor_char_boundary(512)];
    Text::<512>::new(truncated).map_or_else(
        |_| "[unavailable]".to_owned(),
        |text| {
            text.as_str()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        },
    )
}

fn digest(bytes: &[u8]) -> String {
    Hex::<32>::new(Sha256::digest(bytes).into()).to_string()
}

fn date(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(utc_to_the_minute)
        .unwrap_or_else(|| seconds.to_string())
}

#[cfg(test)]
mod tests;
