use std::borrow::Cow;

use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};

use crate::{
    Bounded, Hex, Label, Reading, ScopePath, Text, ValidationError, ValidationResult, Version,
};

macro_rules! labels {
    ($name:ident { $($value:ident),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "kebab-case")]
        pub enum $name { $($value),+ }
    };
}

labels!(LaneState {
    Queued,
    Building,
    Running,
    Waiting,
    Held,
    Stopped,
    Done,
    Failed,
    Unknown
});
labels!(CostClass {
    Low,
    Standard,
    High
});
labels!(Tier { Low, High });
labels!(RequiredGate {
    None,
    Gates,
    OneReview,
    Extra
});
labels!(Verdict { Merge, Hold });
labels!(PlanState {
    Queued,
    Active,
    Blocked,
    Done
});
labels!(MessageKind {
    Notice,
    Request,
    Answer,
    HandoffOffer
});
labels!(IdentityResult {
    Match,
    Mismatch,
    Unknown
});
labels!(Health {
    Healthy,
    Degraded,
    Down,
    Unknown
});
labels!(GuardState {
    Open,
    Held,
    Unknown
});
labels!(HandoffRight {
    ReadStatus,
    DeliverMessage,
    WorkInOwnBranch
});

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
pub enum MeterWindow {
    #[serde(rename = "5h")]
    Hours5,
    #[serde(rename = "7d")]
    Days7,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Activity {
    Idle,
    Busy,
    WaitingInput,
    Unknown,
}

pub type MessageId = Hex<16>;
pub type AuditHash = Hex<32>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lane {
    pub schema: Version,
    pub id: Label,
    pub state: LaneState,
    pub agent: Option<Label>,
    pub project: Option<Label>,
    pub tries: u32,
    pub waiting_on: Bounded<Label, 64>,
    pub wait_reason: Option<Text<256>>,
    pub last_commit: Option<Text<64>>,
    pub last_output: Option<u64>,
    pub tree_cpu_pct: Option<Reading<100_000>>,
    pub tree_rss_bytes: Option<u64>,
    pub stuck: bool,
    pub verdict_url: Option<Text<512>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub schema: Version,
    pub id: Label,
    pub vendor: Label,
    pub cli: Label,
    pub model: Label,
    pub capabilities: Bounded<Label, 32>,
    pub cost_class: CostClass,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AccountLabel {
    pub schema: Version,
    pub label: Label,
    pub owner: Label,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuotaMeter {
    pub schema: Version,
    pub account: Label,
    pub window: MeterWindow,
    pub used_pct: Option<Reading<100>>,
    pub observed_at: u64,
    pub expires_at: u64,
    pub source: Label,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Hold {
    pub schema: Version,
    pub app_or_lane: Label,
    pub reason: Text<256>,
    pub until: Option<u64>,
    pub source: Label,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Gate {
    pub schema: Version,
    pub lane: Label,
    pub tier: Tier,
    pub required: RequiredGate,
    pub verdict: Option<Verdict>,
    pub checker: Option<Label>,
    pub author: Label,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub schema: Version,
    pub id: Label,
    pub area: Label,
    pub state: PlanState,
    pub order: u32,
    pub brief_path_label: Label,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u32", into = "u32")]
pub struct MessageTtl(u32);

impl MessageTtl {
    pub const DEFAULT: Self = Self(86_400);
    pub const MAX: u32 = 604_800;
}

impl TryFrom<u32> for MessageTtl {
    type Error = ValidationError;

    fn try_from(value: u32) -> ValidationResult<Self> {
        if (1..=Self::MAX).contains(&value) {
            Ok(Self(value))
        } else {
            Err(ValidationError::Format)
        }
    }
}

impl From<MessageTtl> for u32 {
    fn from(value: MessageTtl) -> Self {
        value.0
    }
}

impl JsonSchema for MessageTtl {
    fn schema_name() -> Cow<'static, str> {
        "MessageTtl".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({"type": "integer", "minimum": 1, "maximum": Self::MAX})
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub schema: Version,
    pub id: MessageId,
    pub thread: MessageId,
    pub kind: MessageKind,
    pub from: Label,
    pub to: Label,
    pub body: Text<4096>,
    pub created_at: u64,
    pub ttl_secs: MessageTtl,
    pub acked_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Heartbeat {
    pub schema: Version,
    pub host: Label,
    pub lane: Label,
    pub participant: Label,
    pub state: Activity,
    pub model: Option<Label>,
    pub workflow: Option<Label>,
    pub workflow_started_at: Option<u64>,
    pub seq: std::num::NonZeroU64,
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pub schema: Version,
    pub host: Label,
    pub lane: Label,
    pub participant: Label,
    pub state: Activity,
    pub model: Option<Label>,
    pub account_label: Option<Label>,
    pub identity: IdentityResult,
    pub identity_checked_at: Option<u64>,
    pub beat_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LaneCounts {
    pub running: u32,
    pub waiting: u32,
    pub held: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HostStatus {
    pub schema: Version,
    pub host: Label,
    pub lanes: LaneCounts,
    pub presence: Bounded<Session, 256>,
    pub health: Health,
    pub guard: GuardState,
    pub push_blocked: Option<bool>,
    pub surviving_processes: u32,
    pub generation: u64,
    pub issued_at: u64,
    pub expires_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HandoffScope {
    pub paths: Bounded<ScopePath, 64>,
    pub branches: Bounded<ScopePath, 32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Handoff {
    pub schema: Version,
    pub task: Label,
    pub from_host: Label,
    pub to_host: Label,
    pub scope: HandoffScope,
    pub rights: Bounded<HandoffRight, 3>,
    pub expires_at: u64,
    pub nonce: Hex<16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AuditKind {
    Recorded,
    #[serde(rename = "msg.sent")]
    MessageSent,
    #[serde(rename = "msg.delivered")]
    MessageDelivered,
    #[serde(rename = "msg.retried")]
    MessageRetried,
    #[serde(rename = "msg.acked")]
    MessageAcknowledged,
    #[serde(rename = "msg.expired")]
    MessageExpired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum AuditData {
    None,
    Mailbox {
        from: Label,
        to: Label,
        body_bytes: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuditEntry {
    pub schema: Version,
    pub seq: u64,
    pub at: u64,
    pub actor: Label,
    pub kind: AuditKind,
    pub subject: Label,
    pub data: AuditData,
    pub prev_hash: AuditHash,
    pub hash: AuditHash,
}

pub fn record_schemas() -> [(&'static str, Schema); 13] {
    [
        ("lane", schemars::schema_for!(Lane)),
        ("agent", schemars::schema_for!(Agent)),
        ("account-label", schemars::schema_for!(AccountLabel)),
        ("quota-meter", schemars::schema_for!(QuotaMeter)),
        ("hold", schemars::schema_for!(Hold)),
        ("gate", schemars::schema_for!(Gate)),
        ("plan", schemars::schema_for!(Plan)),
        ("message", schemars::schema_for!(Message)),
        ("session", schemars::schema_for!(Session)),
        ("heartbeat", schemars::schema_for!(Heartbeat)),
        ("host-status", schemars::schema_for!(HostStatus)),
        ("handoff", schemars::schema_for!(Handoff)),
        ("audit-entry", schemars::schema_for!(AuditEntry)),
    ]
}
