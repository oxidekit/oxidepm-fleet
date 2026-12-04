use std::fmt::Write;

use chrono::{DateTime, Utc};
use fleet_store::{DeliveryState, LaneEvent, Store, StoreError};
use fleet_types::{AuditKind, Label, LaneId, MaskedLabel, MessageId, Text};
use serde::Serialize;

#[derive(Serialize)]
pub struct ThreadView {
    pub id: MessageId,
    pub entries: Vec<Entry>,
}

#[derive(Serialize)]
pub struct Entry {
    pub at: u64,
    #[serde(flatten)]
    pub data: EntryData,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntryData {
    Message {
        id: MessageId,
        agent: Label,
        host: Option<Label>,
        account_label: MaskedLabel,
        recipient: LaneId,
        body: Text<4096>,
        state: DeliveryState,
        unacked_minutes: Option<u64>,
        untrusted: bool,
    },
    Acknowledgment {
        id: MessageId,
        recipient: LaneId,
    },
    LaneEvent {
        lane: Label,
        event: AuditKind,
        seq: u64,
    },
}

pub fn read(store: &Store, id: MessageId, now: u64) -> Result<Option<ThreadView>, StoreError> {
    let Some(history) = store.thread_history(id, now)? else {
        return Ok(None);
    };
    let mut entries = Vec::new();
    for row in history.messages {
        let message = row.message;
        let acked_at = message.acked_at.filter(|&at| at <= now);
        if let Some(at) = acked_at {
            entries.push(Entry {
                at,
                data: EntryData::Acknowledgment {
                    id: message.id,
                    recipient: message.to.clone(),
                },
            });
        }
        let state = if row.state == DeliveryState::Acknowledged && acked_at.is_none() {
            if row.delivered_at.is_some_and(|at| at <= now) {
                DeliveryState::Delivered
            } else {
                DeliveryState::Pending
            }
        } else {
            row.state
        };
        entries.push(Entry {
            at: message.created_at,
            data: EntryData::Message {
                id: message.id,
                agent: message.from,
                host: row.sender_host,
                account_label: row.sender_account,
                recipient: message.to,
                body: message.body,
                state,
                unacked_minutes: acked_at
                    .is_none()
                    .then_some((now - message.created_at) / 60),
                untrusted: true,
            },
        });
    }
    entries.extend(history.lane_events.into_iter().map(
        |LaneEvent {
             at,
             lane,
             kind,
             seq,
         }| Entry {
            at,
            data: EntryData::LaneEvent {
                lane,
                event: kind,
                seq,
            },
        },
    ));
    entries.sort_by_key(|entry| match &entry.data {
        EntryData::Message { id, .. } => (entry.at, 0, Some(*id), 0),
        EntryData::Acknowledgment { id, .. } => (entry.at, 1, Some(*id), 0),
        EntryData::LaneEvent { seq, .. } => (entry.at, 2, None, *seq),
    });
    Ok(Some(ThreadView { id, entries }))
}

impl ThreadView {
    pub fn render_text(&self) -> String {
        let mut text = format!("Thread {}\n", self.id);
        for entry in &self.entries {
            let time = i64::try_from(entry.at)
                .ok()
                .and_then(|at| DateTime::<Utc>::from_timestamp(at, 0))
                .map_or_else(
                    || format!("Unix {}", entry.at),
                    |at| at.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
                );
            match &entry.data {
                EntryData::Message {
                    id,
                    agent,
                    host,
                    account_label,
                    recipient,
                    body,
                    state,
                    unacked_minutes,
                    ..
                } => {
                    let host = host.as_ref().map_or("unknown", Label::as_str);
                    let state = match state {
                        DeliveryState::Pending => "pending",
                        DeliveryState::Delivered => "delivered",
                        DeliveryState::Acknowledged => "acknowledged",
                        DeliveryState::Expired => "expired",
                    };
                    let _ = write!(text, "{time}  Message {id} · [untrusted] · {state}");
                    if let Some(minutes) = unacked_minutes {
                        let _ = write!(text, " · unacked for {minutes} minutes");
                    }
                    let _ = writeln!(
                        text,
                        "\n  {host} / {agent} / {} → {recipient}",
                        account_label.as_str()
                    );
                    for line in body.as_str().split('\n') {
                        text.push_str("  > ");
                        for ch in line.chars() {
                            match ch {
                                '\t' => text.push(ch),
                                ch if ch.is_control()
                                    || matches!(ch, '\u{200b}'..='\u{200d}' | '\u{feff}') =>
                                {
                                    text.extend(ch.escape_default());
                                }
                                _ => text.push(ch),
                            }
                        }
                        text.push('\n');
                    }
                }
                EntryData::Acknowledgment { id, recipient } => {
                    let _ = writeln!(text, "{time}  Acknowledged {id} by {recipient}");
                }
                EntryData::LaneEvent { lane, event, .. } => {
                    let event = match event {
                        AuditKind::GateAssessed => "gate assessed",
                        AuditKind::GateVerdict => "gate verdict",
                        AuditKind::SessionSeen => "session seen",
                        AuditKind::SessionLost => "session lost",
                        AuditKind::SessionIdentityChanged => "session identity changed",
                        AuditKind::SessionIdentityMismatch => "session identity mismatch",
                        _ => "recorded",
                    };
                    let _ = writeln!(text, "{time}  Lane {lane} · {event}");
                }
            }
        }
        text
    }
}
