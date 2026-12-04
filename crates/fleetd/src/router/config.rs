use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::Path;

use fleet_store::private::PrivateDir;
use fleet_types::{Bounded, CostClass, Label, Reading};
use serde::Deserialize;

const MAX_CONFIG_BYTES: u64 = 128 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read Fleet configuration")]
    Read(#[from] io::Error),
    #[error("invalid Fleet configuration")]
    Invalid,
    #[error("project {project} owned by {owner} lists agent {agent} on an account owned by {account_owner}: refusing to route across owners")]
    AcrossOwners {
        project: Label,
        owner: Label,
        agent: Label,
        account_owner: Label,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Account {
    label: Label,
    owner: Label,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agent {
    pub id: Label,
    pub vendor: Label,
    pub cli: Label,
    pub model: Label,
    pub capabilities: Bounded<Label, 32>,
    #[serde(deserialize_with = "cost")]
    pub cost_class: CostClass,
    pub account: Label,
}

fn cost<'de, D: serde::Deserializer<'de>>(input: D) -> Result<CostClass, D::Error> {
    String::deserialize(input)?
        .parse()
        .map_err(serde::de::Error::custom)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    name: Label,
    owner: Label,
    allowed_agents: Bounded<Label, 256>,
}

#[derive(Clone, Copy, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub(super) enum Preference {
    #[default]
    Cheapest,
    First,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Settings {
    pub sticky_secs: u64,
    pub low_quota_pct: Reading<100>,
    pub prefer: Preference,
    pub allow_stale_meters: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            sticky_secs: 3600,
            low_quota_pct: Reading::try_from(85.0).expect("in range"),
            prefer: Preference::Cheapest,
            allow_stale_meters: false,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    account: Vec<Account>,
    #[serde(default)]
    agent: Vec<Agent>,
    #[serde(default)]
    project: Vec<Project>,
    #[serde(default)]
    router: Settings,
}

pub struct Config {
    pub(super) agents: BTreeMap<Label, Agent>,
    pub(super) projects: BTreeMap<Label, Bounded<Label, 256>>,
    pub(super) settings: Settings,
}

impl Config {
    pub fn agent(&self, id: &Label) -> Option<&Agent> {
        self.agents.get(id)
    }

    pub fn load(root: &Path) -> Result<Self, ConfigError> {
        let file = PrivateDir::open(root)?.open_file("fleet.toml")?;
        let mut input = String::new();
        file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut input)?;
        Self::parse(&input)
    }

    pub fn parse(input: &str) -> Result<Self, ConfigError> {
        if input.len() as u64 > MAX_CONFIG_BYTES {
            return Err(ConfigError::Invalid);
        }
        let file: File = toml::from_str(input).map_err(|_| ConfigError::Invalid)?;
        let mut accounts = BTreeMap::new();
        for account in file.account {
            if accounts.insert(account.label, account.owner).is_some() {
                return Err(ConfigError::Invalid);
            }
        }
        let mut agents = BTreeMap::new();
        for agent in file.agent {
            if !accounts.contains_key(&agent.account)
                || agents.insert(agent.id.clone(), agent).is_some()
            {
                return Err(ConfigError::Invalid);
            }
        }
        let mut projects = BTreeMap::new();
        for project in file.project {
            if !accounts.values().any(|owner| *owner == project.owner) {
                return Err(ConfigError::Invalid);
            }
            let mut seen = BTreeSet::new();
            for id in project.allowed_agents.iter() {
                let agent = agents.get(id).ok_or(ConfigError::Invalid)?;
                let owner = &accounts[&agent.account];
                if *owner != project.owner {
                    return Err(ConfigError::AcrossOwners {
                        project: project.name,
                        owner: project.owner,
                        agent: id.clone(),
                        account_owner: owner.clone(),
                    });
                }
                if !seen.insert(id) {
                    return Err(ConfigError::Invalid);
                }
            }
            if projects
                .insert(project.name, project.allowed_agents)
                .is_some()
            {
                return Err(ConfigError::Invalid);
            }
        }
        Ok(Self {
            agents,
            projects,
            settings: file.router,
        })
    }
}
