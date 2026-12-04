use std::io;
use std::path::Path;

use fleet_store::private::PrivateDir;
use fleet_store::{Store, StoreError};
use fleet_types::{AuditData, Label, Text};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::inputs::read_file;

const HOST_MAX_AGE: u64 = 300;
const ROW_LIMIT: usize = 64;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Recorded {
    questions: Vec<Question>,
    hosts: Vec<Host>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Question {
    id: Label,
    #[serde(deserialize_with = "question_text")]
    text: String,
    asked_at: u64,
}

fn question_text<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> std::result::Result<String, D::Error> {
    let value = String::deserialize(input)?;
    Text::<4096>::new(value)
        .map(|text| text.as_str().to_owned())
        .map_err(serde::de::Error::custom)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Host {
    name: Label,
    observed_at: Option<u64>,
}

#[derive(Deserialize, Default)]
struct Train {
    free_slots: usize,
    queue: Vec<QueueRow>,
    batches: Vec<Batch>,
}

#[derive(Deserialize, serde::Serialize)]
struct QueueRow {
    lane: Label,
    areas: Vec<Label>,
    state: QueueState,
    reason: Option<WaitReason>,
}

#[derive(Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum QueueState {
    Applying,
    Offered,
    Waiting,
    Integrated,
    Batching,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum WaitReason {
    NoSlots,
    AreaBusy { areas: Vec<Label> },
    UnmappedArea,
    UnknownActiveArea,
    BranchUnavailable,
    BranchMoved,
    ReviewUnavailable,
    WorktreeUnconfirmed,
    AwaitingVerdict,
    GateHeld,
}

#[derive(Deserialize, serde::Serialize)]
struct Batch {
    members: Vec<fleet_types::BatchMember>,
    state: BatchState,
    evidence: Option<Label>,
    #[serde(default)]
    children: Vec<Batch>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum BatchState {
    AwaitingCheck,
    Passed,
    Failed,
    Split,
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub(crate) fn load(root: &Path, now: u64) -> Result<Value> {
    let home = PrivateDir::open(root)?;
    let recorded: Recorded = json_file(&home, "web-recorded.json")?.unwrap_or_default();
    let train = json_file::<Train>(&home, "web-train.json")?;
    let locks = train.as_ref().map(|train| {
        train
            .queue
            .iter()
            .filter(|row| row.state == QueueState::Applying)
            .flat_map(|row| {
                row.areas
                    .iter()
                    .map(|area| json!({"area": area, "lane": row.lane}))
            })
            .collect::<Vec<_>>()
    });
    let report = home.check_file("morning-report.txt");
    let report_url = match report {
        Ok(()) => Some("/morning-report"),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let hosts: Vec<_> = recorded
        .hosts
        .iter()
        .map(|host| {
            let age = host.observed_at.and_then(|at| now.checked_sub(at));
            json!({
                "name": host.name,
                "observed_at": host.observed_at,
                "age_secs": age,
                "status": match age {
                    None => "unknown",
                    Some(age) if age >= HOST_MAX_AGE => "stale",
                    Some(_) => "fresh",
                },
            })
        })
        .collect();

    let mut data = json!({
        "version": 1,
        "routing": [],
        "holds": {"rows": [], "stale_sources": ["core", "guard"]},
        "gates": [],
        "train": {
            "free_slots": train.as_ref().map(|train| train.free_slots),
            "queue": train.as_ref().map_or(&[][..], |train| train.queue.as_slice()),
            "batches": train.as_ref().map_or(&[][..], |train| train.batches.as_slice()),
            "area_locks": locks.unwrap_or_default(),
            "proposals": [],
        },
        "presence": [],
        "threads": [],
        "questions": recorded.questions,
        "morning_report": {"url": report_url},
        "hosts": hosts,
    });

    match Store::open_read_only(root) {
        Ok(store) => add_store(&mut data, &store, now)?,
        Err(StoreError::Io(error)) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    Ok(data)
}

fn add_store(data: &mut Value, store: &Store, now: u64) -> Result<()> {
    let (presence, sampled_at) = store.sessions(now)?;
    let routes = store.recent_route_decisions(ROW_LIMIT)?;
    let routes = routes
        .into_iter()
        .filter_map(|entry| {
            let AuditData::Route {
                chosen,
                candidates,
                eligible,
            } = entry.data
            else {
                return None;
            };
            Some(json!({
                "at": entry.at,
                "project": entry.subject,
                "chosen": chosen,
                "candidates": candidates,
                "eligible": eligible,
            }))
        })
        .collect::<Vec<_>>();
    data["routing"] = json!(routes);
    data["holds"] = serde_json::to_value(store.holds(now)?)?;
    data["gates"] = serde_json::to_value(store.recent_gates(ROW_LIMIT)?)?;
    data["train"]["proposals"] = serde_json::to_value(store.recent_merge_proposals(ROW_LIMIT)?)?;
    data["presence"] = serde_json::to_value(
        presence
            .iter()
            .map(|row| row.view(sampled_at, 600))
            .collect::<Vec<_>>(),
    )?;
    data["threads"] = serde_json::to_value(store.thread_directory(now)?)?;
    Ok(())
}

pub(crate) fn morning_report(root: &Path) -> Result<Option<String>> {
    Ok(read_file(&PrivateDir::open(root)?, "morning-report.txt")?
        .map(String::from_utf8)
        .transpose()?)
}

fn json_file<T: serde::de::DeserializeOwned>(home: &PrivateDir, name: &str) -> Result<Option<T>> {
    Ok(read_file(home, name)?
        .as_deref()
        .map(serde_json::from_slice)
        .transpose()?)
}
