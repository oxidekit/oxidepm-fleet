use serde::{Deserialize, Serialize};

use crate::{Label, Text};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HoldOrigin {
    Operator,
    Guard,
    Sentinel,
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HoldFeed {
    Core,
    Guard,
}

impl HoldFeed {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Guard => "guard",
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HoldRecord {
    pub target: Text<256>,
    pub project: Option<Label>,
    pub account: Option<Label>,
    pub reason: Text<256>,
    pub until: Option<u64>,
    pub source: HoldOrigin,
    pub set_at: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HoldRow {
    #[serde(flatten)]
    pub hold: HoldRecord,
    pub waiting: String,
    pub age_secs: u64,
}

#[derive(Debug, Serialize)]
pub struct HoldPanel {
    pub rows: Vec<HoldRow>,
    pub stale_sources: Vec<HoldFeed>,
}

#[derive(Clone, Debug)]
pub struct StickyRecord {
    pub lane: Label,
    pub agent: Label,
    pub account: Label,
    pub chosen_at: u64,
}
