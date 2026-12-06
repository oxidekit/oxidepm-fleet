use std::io::Read;

use chrono::DateTime;
use fleet_store::private::PrivateDir;
use fleet_types::{Label, Version};
use serde::{de::DeserializeOwned, Deserialize};

use super::{date, digest, public_text, Evidence, Level, Section, Window};
use crate::watchers::{self, Condition, Event, History};

const MAX_CAPTURE: u64 = 256 * 1024;

struct Capture<T> {
    value: T,
    id: String,
}

impl<T> Capture<T> {
    fn evidence(&self, item: impl std::fmt::Display) -> Evidence {
        Evidence::recorded(format!("{}:{item}", self.id))
    }
}

fn capture<T: DeserializeOwned>(
    home: Option<&PrivateDir>,
    name: &str,
    id: &str,
) -> Option<Capture<T>> {
    let mut bytes = Vec::new();
    home?
        .open_file(name)
        .ok()?
        .take(MAX_CAPTURE + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_CAPTURE {
        return None;
    }
    Some(Capture {
        value: serde_json::from_slice(&bytes).ok()?,
        id: format!("{id}:{}", &digest(&bytes)[..16]),
    })
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LedgerInput {
    Cli { result: Ledger },
    Bare(Ledger),
}

#[derive(Deserialize)]
struct Ledger {
    generated_at: u64,
    window: LedgerWindow,
    road: Road,
    moved_rows: Items<Move>,
}

#[derive(Deserialize)]
struct LedgerWindow {
    since: u64,
    until: u64,
    unplaced_events: usize,
}

#[derive(Deserialize)]
struct Items<T> {
    items: Vec<T>,
    more: usize,
}

#[derive(Deserialize)]
struct Road {
    percent_now: u8,
    percent_at_start: Option<u8>,
    changes: Items<RoadChange>,
}

#[derive(Deserialize)]
struct RoadChange {
    at: Option<u64>,
    from_version: u32,
    to_version: u32,
    before_percent: u8,
    after_percent: u8,
    reason: String,
}

#[derive(Deserialize)]
struct Move {
    at: Option<u64>,
    id: String,
    before: Option<Progress>,
    after: Option<Progress>,
}

#[derive(Deserialize)]
struct Progress {
    steps: u8,
    state: String,
}

fn progress(value: Option<&Progress>) -> String {
    value.map_or_else(
        || "absent".into(),
        |value| {
            let unit = if value.steps == 1 { "step" } else { "steps" };
            format!(
                "{} with {} {unit} recorded",
                public_text(&value.state),
                value.steps
            )
        },
    )
}

pub(super) fn ledger(home: Option<&PrivateDir>, window: Window, section: &mut Section) {
    let Some(capture) = capture::<LedgerInput>(home, "report-ledger.json", "ledger") else {
        return;
    };
    let (LedgerInput::Cli { result: ledger } | LedgerInput::Bare(ledger)) = &capture.value;
    if !window.contains(ledger.generated_at / 1000)
        || ledger.window.until != ledger.generated_at
        || ledger.window.since > ledger.window.until
        || ledger.road.percent_now > 100
    {
        return;
    }
    let road = &ledger.road;
    let captured_at = date(ledger.generated_at / 1000);
    let opening = road
        .percent_at_start
        .filter(|&percent| percent <= 100 && ledger.window.since / 1000 == window.since);
    if let Some(percent) = opening {
        section.add(
            format!(
                "Road progress went from {percent}% at the start to {}% at {captured_at}.",
                road.percent_now
            ),
            capture.evidence("summary"),
        );
    } else {
        section.add(
            format!("Road progress was {}% at {captured_at}.", road.percent_now),
            capture.evidence("summary"),
        );
        section.missing("Opening progress for the requested window is unavailable.");
    }

    let contains = |at: Option<u64>| {
        at.is_some_and(|at| {
            (ledger.window.since..=ledger.window.until).contains(&at) && window.contains(at / 1000)
        })
    };
    for (index, jump) in road
        .changes
        .items
        .iter()
        .enumerate()
        .filter(|(_, row)| contains(row.at))
    {
        if jump.before_percent > 100 || jump.after_percent > 100 {
            continue;
        }
        section.add(
            format!(
                "Road v{} → v{} changed the progress baseline from {}% to {}% ({}).",
                jump.from_version,
                jump.to_version,
                jump.before_percent,
                jump.after_percent,
                public_text(&jump.reason),
            ),
            capture.evidence(format_args!("road-{}", index + 1)),
        );
    }
    for (index, row) in ledger
        .moved_rows
        .items
        .iter()
        .enumerate()
        .filter(|(_, row)| contains(row.at))
    {
        section.add(
            format!(
                "{} moved from {} to {}.",
                public_text(&row.id),
                progress(row.before.as_ref()),
                progress(row.after.as_ref()),
            ),
            capture.evidence(format_args!("move-{}", index + 1)),
        );
    }
    if ledger.window.since / 1000 > window.since {
        section.add(
            format!(
                "The ledger capture covers activity from {}.",
                date(ledger.window.since / 1000)
            ),
            capture.evidence("window"),
        );
    }
    if road.changes.more > 0 || ledger.moved_rows.more > 0 || ledger.window.unplaced_events > 0 {
        section.add(
            format!(
                "The ledger omitted {} road changes, {} row moves and {} events with uncertain timing from its detail.",
                road.changes.more, ledger.moved_rows.more, ledger.window.unplaced_events,
            ),
            capture.evidence("window"),
        );
    }
}

pub(super) fn watch(
    home: Option<&PrivateDir>,
    window: Window,
    merges: &mut Section,
    loops: &mut Section,
) {
    let Some(mut capture) = capture::<History>(home, "report-watch.json", "watch") else {
        merges.missing("Recorded merge history is unavailable.");
        return;
    };
    capture.value.frames.retain(|frame| frame.at <= window.now);
    let Ok(replay) = watchers::replay(&capture.value) else {
        merges.missing("Recorded merge history is unavailable.");
        return;
    };

    let mut merged = false;
    for (i, frame) in capture
        .value
        .frames
        .iter()
        .enumerate()
        .filter(|(_, frame)| window.contains(frame.at))
    {
        for (j, event) in frame.events.iter().enumerate() {
            if let Event::Merged { lane, branch, .. } = event {
                merges.add(
                    format!(
                        "{} in {} merged from {} at {}.",
                        lane,
                        replay.project,
                        branch.as_str(),
                        date(frame.at)
                    ),
                    capture.evidence(format_args!("{}-event-{}", i + 1, j + 1)),
                );
                merged = true;
            }
        }
    }
    let Some(last) = replay.frames.last() else {
        merges.missing("Recorded merge history is unavailable.");
        return;
    };
    let evidence = capture.evidence(format_args!("frame-{}", replay.frames.len()));
    if !merged {
        merges.add(
            "The available history contains no merges in this period.",
            evidence.clone(),
        );
    }
    let age = window.now.saturating_sub(last.at);
    let timing = if age >= capture.value.policy.stale_after_secs.get() {
        format!("Last recorded {age} seconds ago, stale")
    } else {
        format!("Recorded {age} seconds ago")
    };
    let mut found = false;
    for condition in replay.active {
        let (kind, hold) = match condition {
            Condition::RejectionLoop { hold } => ("Rejection loop", hold),
            Condition::RevertLoop { hold, .. } => ("Merge and revert loop", hold),
            _ => continue,
        };
        found = true;
        loops.add(
            format!(
                "{timing}. {kind} for {} on {}.",
                hold.lane,
                hold.branch.as_str()
            ),
            evidence.clone(),
        );
    }
    if !found {
        loops.add(
            format!("{timing}. No active merge loops in the record."),
            evidence,
        );
    }
}

#[derive(Deserialize)]
struct Inbox {
    status: InboxStatus,
    stale_since: Option<String>,
    data: Option<Questions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum InboxStatus {
    Ok,
    Unavailable,
}

#[derive(Deserialize)]
struct Questions {
    questions: Vec<Question>,
    skipped: usize,
}

#[derive(Deserialize)]
struct Question {
    id: String,
    status: QuestionStatus,
    text: String,
    recommended_default: Option<String>,
    asked_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum QuestionStatus {
    Open,
    Answered,
    Expired,
}

pub(super) fn decisions(home: Option<&PrivateDir>, window: Window, section: &mut Section) {
    let Some(capture) = capture::<Inbox>(home, "report-questions.json", "questions") else {
        return;
    };
    let Inbox {
        status: InboxStatus::Ok,
        stale_since: None,
        data: Some(questions),
    } = &capture.value
    else {
        return;
    };
    for (index, question) in questions.questions.iter().enumerate() {
        let at = DateTime::parse_from_rfc3339(&question.asked_at)
            .ok()
            .and_then(|at| u64::try_from(at.timestamp()).ok());
        if !matches!(question.status, QuestionStatus::Open) || at.is_none_or(|at| at > window.now) {
            continue;
        }
        let default = question.recommended_default.as_deref().map_or_else(
            || "No recommended default".into(),
            |value| format!("Recommended default — {}", public_text(value)),
        );
        section.add(
            format!(
                "{} recorded open — {}. {default}.",
                public_text(&question.id),
                public_text(&question.text)
            ),
            capture.evidence(index + 1),
        );
    }
    if questions.skipped > 0 {
        section.add(
            format!("The inbox skipped {} questions.", questions.skipped),
            capture.evidence("inbox"),
        );
    }
    if section.claims.is_empty() {
        section.add(
            "The recorded inbox has no open questions.",
            capture.evidence("inbox"),
        );
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DrainState {
    Draining,
    Drained,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Drain {
    schema: Version,
    state: DrainState,
    observed_at: u64,
    expires_at: u64,
    evidence: Label,
}

pub(super) fn drain(home: Option<&PrivateDir>, now: u64) -> Option<(DrainState, Evidence)> {
    let capture = capture::<Drain>(home, "report-drain.json", "drain")?;
    let Drain {
        schema: Version,
        state,
        observed_at,
        expires_at,
        evidence,
    } = capture.value;
    if observed_at > now || now >= expires_at || now.saturating_sub(observed_at) >= 300 {
        return None;
    }
    Some((
        state,
        Evidence {
            id: format!("{}:{evidence}", capture.id),
            level: Level::OperatorRecorded,
        },
    ))
}
