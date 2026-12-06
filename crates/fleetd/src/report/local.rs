use std::collections::BTreeMap;
use std::num::NonZeroU64;
use std::path::Path;

use fleet_store::{private::PrivateDir, ObservationTiming, Store};
use fleet_types::{Activity, AuditData, AuditKind, Label, LaneState, MeterWindow, RequiredGate};

use super::{date, digest, enum_label, public_text, Evidence, Level, Result, Section, Window};
use crate::presence::{MeterReader, MeterState};
use crate::router::Config;

pub(super) fn lanes(
    store: Option<&Store>,
    now: u64,
    section: &mut Section,
    stuck: &mut Section,
) -> Result<(Option<Evidence>, bool)> {
    let Some(store) = store else {
        return Ok((None, false));
    };
    let timing = ObservationTiming::for_poll(NonZeroU64::new(30).expect("positive poll"));
    let mut rows = store.observations(now, timing)?;
    rows.sort_by_cached_key(|row| (enum_label(row.lane.state), row.lane.name.clone()));
    let mut active = None;
    let mut known = !rows.is_empty();
    for row in rows {
        let lane = public_text(&row.lane.name);
        let id = row.lane.id.map_or_else(
            || digest(row.lane.name.as_bytes())[..16].to_owned(),
            |id| id.to_string(),
        );
        let evidence = Evidence::recorded(format!("lane:{id}:{}", row.observed_at));
        let state = enum_label(row.lane.state);
        if row.stale || row.observed_at > now {
            known = false;
            section.add(
                format!(
                    "{lane} last recorded {state} (stale, {} seconds old).",
                    row.age_secs
                ),
                evidence.clone(),
            );
            if row.lane.stuck {
                stuck.add(
                    format!(
                        "{lane} was last marked stuck (stale, {} seconds old).",
                        row.age_secs
                    ),
                    evidence,
                );
            }
            continue;
        }
        section.add(format!("{lane} is {state}."), evidence.clone());
        if row.lane.stuck {
            let silence = row.lane.last_output_secs.map_or_else(
                || "last output time unknown".into(),
                |age| format!("last output {age} seconds before observation"),
            );
            stuck.add(
                format!("{lane} is marked stuck, {silence}."),
                evidence.clone(),
            );
        }
        if matches!(
            row.lane.state,
            LaneState::Starting
                | LaneState::Building
                | LaneState::Running
                | LaneState::Stopping
                | LaneState::Unhealthy
        ) || row
            .lane
            .tree
            .as_ref()
            .is_some_and(|tree| tree.process_count > 0)
        {
            active.get_or_insert(evidence);
        }
    }

    for row in store.sessions(now)?.0 {
        let Some(beat_at) = row.beat_at.filter(|&beat| beat <= now) else {
            continue;
        };
        if row.fresh_until.is_some_and(|expiry| expiry > now)
            && matches!(row.state, Activity::Busy | Activity::WaitingInput)
        {
            active.get_or_insert_with(|| {
                Evidence::recorded(format!(
                    "presence:{}:{}:{}:{beat_at}",
                    row.host, row.lane, row.participant
                ))
            });
        }
    }
    Ok((active, known))
}

pub(super) fn holds(store: Option<&Store>, now: u64, section: &mut Section) -> Result<()> {
    let Some(store) = store else {
        return Ok(());
    };
    let panel = store.holds(now)?;
    if !panel.stale_sources.is_empty() {
        section.missing("One or more hold sources are stale or unavailable.");
    }
    if panel.rows.is_empty() && panel.stale_sources.is_empty() {
        section.add(
            "The current hold panel is empty.",
            Evidence::recorded(format!("holds:{now}")),
        );
    }
    for row in panel.rows {
        let evidence = digest(&serde_json::to_vec(&row.hold)?);
        let until = row
            .hold
            .until
            .map_or_else(|| "no expiry recorded".into(), date);
        let target = public_text(row.hold.target.as_str());
        let reason = public_text(row.hold.reason.as_str());
        section.add(
            format!(
                "Hold recorded for {target} ({}, {until}) — {reason}.",
                enum_label(row.hold.source)
            ),
            Evidence::recorded(format!("hold:{}", &evidence[..16])),
        );
    }
    Ok(())
}

pub(super) fn events(
    store: Option<&Store>,
    root: &Path,
    window: Window,
    merges: &mut Section,
    agents: &mut Section,
) -> Result<()> {
    let Some(store) = store else {
        return Ok(());
    };
    let (entries, truncated) = store.report_events(window.since, window.now)?;
    let mut routes: BTreeMap<Label, (usize, u64, u64)> = BTreeMap::new();
    for entry in entries {
        match (entry.kind, entry.data) {
            (
                AuditKind::GateVerdict,
                AuditData::Gate {
                    project,
                    revision,
                    required,
                    evidence,
                    verdict: Some(verdict),
                    checks_passed,
                    ..
                },
            ) => {
                let reference = evidence.map_or_else(
                    || "no gate reference recorded".into(),
                    |id| format!("gate reference {id}"),
                );
                let level = if required == RequiredGate::Gates && checks_passed == Some(true) {
                    Level::BotProven
                } else {
                    Level::Recorded
                };
                merges.add(
                    format!(
                        "Gate verdict {} for {project}/{} at {revision} ({reference}).",
                        enum_label(verdict),
                        entry.subject
                    ),
                    Evidence {
                        id: format!("audit:{}", entry.seq),
                        level,
                    },
                );
            }
            (
                AuditKind::RouterDecision,
                AuditData::Route {
                    chosen: Some(agent),
                    ..
                },
            ) => {
                let (count, first, last) = routes.entry(agent).or_insert((0, entry.seq, entry.seq));
                *count += 1;
                *first = (*first).min(entry.seq);
                *last = (*last).max(entry.seq);
            }
            _ => (),
        }
    }

    let config = Config::load(root).ok();
    for (agent, (count, first, last)) in routes {
        let account = config.as_ref().and_then(|config| config.agent(&agent));
        let label = account.map_or_else(
            || "current account label unknown".into(),
            |agent| format!("current account {}", agent.account),
        );
        let times = if count == 1 {
            "selection"
        } else {
            "selections"
        };
        agents.add(
            format!("{agent} had {count} recorded {times} ({label})."),
            Evidence::recorded(format!("audit:{first}-{last}")),
        );
    }
    if truncated {
        merges.missing("The audit window exceeded the report limit. Earlier gate verdicts and agent selections may be absent.");
    }
    Ok(())
}

pub(super) fn quota(home: Option<&PrivateDir>, now: u64, section: &mut Section) -> Result<()> {
    let Some(home) = home else {
        return Ok(());
    };
    let mut reader = MeterReader::open(home.path())?;
    reader.refresh(now);
    if reader.rejection().is_some() {
        section.missing("Current account quota readings are unavailable.");
    }
    for (account, window) in reader.keys() {
        let meter = reader.reading(account, *window, now);
        let Some(at) = meter.observed_at.filter(|&at| at <= now) else {
            continue;
        };
        let interval = match window {
            MeterWindow::Hours5 => "5h",
            MeterWindow::Days7 => "7d",
        };
        let freshness = match meter.state {
            MeterState::Fresh => "fresh",
            MeterState::Stale => "stale",
            MeterState::Unavailable => "unavailable",
        };
        let reading = meter
            .used_pct
            .map_or_else(|| "unknown".to_owned(), |used| format!("{used}% used"));
        section.add(
            format!(
                "{account} {interval} quota — {reading} ({freshness}, {} seconds old).",
                now - at
            ),
            Evidence::recorded(format!("meter:{account}:{interval}:{at}")),
        );
    }
    Ok(())
}
