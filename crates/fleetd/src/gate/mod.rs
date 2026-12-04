use std::io::{self, Read};
use std::num::NonZeroU32;
use std::path::{Component, Path};

use fleet_store::private::PrivateDir;
use fleet_types::{reject_secret_like, GateAssessment, GateKey, Label, RequiredGate, Tier};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::Deserialize;

const DEFAULT: &str = include_str!("../../../../policies/default.toml");
const POLICY_LIMIT: u64 = 32 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum GateError {
    #[error("could not read project policy")]
    Read(#[from] io::Error),
    #[error("invalid project policy")]
    Policy,
    #[error("invalid diff summary")]
    Diff,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diff {
    pub key: GateKey,
    pub author: Label,
    pub public: bool,
    pub added: u64,
    pub removed: u64,
    pub paths: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rules {
    large_diff_lines: u64,
    sample_every: NonZeroU32,
    all_high: bool,
    high_required: RequiredGate,
    low_required: RequiredGate,
    high_paths: Vec<String>,
    low_paths: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Overrides {
    large_diff_lines: Option<u64>,
    sample_every: Option<NonZeroU32>,
    all_high: Option<bool>,
    high_required: Option<RequiredGate>,
    low_required: Option<RequiredGate>,
    high_paths: Option<Vec<String>>,
    low_paths: Option<Vec<String>>,
}

pub struct Policy {
    rules: Rules,
    high: GlobSet,
    low: GlobSet,
}

impl Policy {
    pub fn load(root: &Path, project: &Label) -> Result<Self, GateError> {
        let directory = match PrivateDir::open(&root.join("policies")) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::parse(""),
            Err(error) => return Err(error.into()),
        };
        let file = match directory.open_file(&format!("{project}.toml")) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Self::parse(""),
            Err(error) => return Err(error.into()),
        };
        let mut input = String::new();
        file.take(POLICY_LIMIT + 1).read_to_string(&mut input)?;
        Self::parse(&input)
    }

    pub fn parse(override_text: &str) -> Result<Self, GateError> {
        if override_text.len() as u64 > POLICY_LIMIT {
            return Err(GateError::Policy);
        }
        let default: Rules = toml::from_str(DEFAULT).map_err(|_| GateError::Policy)?;
        let overrides: Overrides = toml::from_str(override_text).map_err(|_| GateError::Policy)?;
        let rules = Rules {
            large_diff_lines: overrides
                .large_diff_lines
                .unwrap_or(default.large_diff_lines),
            sample_every: overrides.sample_every.unwrap_or(default.sample_every),
            all_high: overrides.all_high.unwrap_or(default.all_high),
            high_required: overrides.high_required.unwrap_or(default.high_required),
            low_required: overrides.low_required.unwrap_or(default.low_required),
            high_paths: overrides.high_paths.unwrap_or(default.high_paths),
            low_paths: overrides.low_paths.unwrap_or(default.low_paths),
        };
        if rules.high_required == RequiredGate::None {
            return Err(GateError::Policy);
        }
        let high = globs(&rules.high_paths)?;
        let low = globs(&rules.low_paths)?;
        Ok(Self { rules, high, low })
    }

    pub fn classify(&self, diff: Diff) -> Result<GateAssessment, GateError> {
        if diff.paths.len() > 4096
            || diff.paths.iter().any(|value| {
                value.is_empty()
                    || value.len() > 4096
                    || value.chars().any(char::is_control)
                    || reject_secret_like(value).is_err()
                    || Path::new(value)
                        .components()
                        .any(|part| !matches!(part, Component::Normal(_)))
            })
        {
            return Err(GateError::Diff);
        }
        let lines = diff.added.saturating_add(diff.removed);
        let high = self.rules.all_high
            || diff.public
            || lines > self.rules.large_diff_lines
            || (lines > 0 && diff.paths.is_empty())
            || diff
                .paths
                .iter()
                .any(|path| self.high.is_match(path) || !self.low.is_match(path));
        let (tier, required) = if high {
            (Tier::High, self.rules.high_required)
        } else {
            (Tier::Low, self.rules.low_required)
        };
        Ok(GateAssessment {
            key: diff.key,
            author: diff.author,
            tier,
            required,
            sample_every: self.rules.sample_every,
        })
    }
}

fn globs(patterns: &[String]) -> Result<GlobSet, GateError> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(
            GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .map_err(|_| GateError::Policy)?,
        );
    }
    builder.build().map_err(|_| GateError::Policy)
}
