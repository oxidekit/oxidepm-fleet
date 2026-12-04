use fleet_types::{Label, LaneState, ScopePath};
use serde::{Deserialize, Serialize};

use super::ReplayError;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recorded<T> {
    pub at: u64,
    #[serde(default)]
    pub stale: bool,
    pub value: T,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub state: LaneState,
    pub revision: Option<Label>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GitState {
    pub branch: ScopePath,
    pub tip: Option<Label>,
    pub integration: Integration,
    pub clean: Option<bool>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Integration {
    Merged { commit: Label },
    Unmerged,
    Unknown,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaneSources {
    pub lane: Label,
    pub view: Option<Recorded<Status>>,
    pub git: Option<Recorded<GitState>>,
    pub dashboard: Option<Recorded<Status>>,
    pub ledger: Option<Recorded<Status>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    View,
    Git,
    Dashboard,
    Ledger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Issue {
    DoneWithoutMerge,
    MergedWhileOpen,
    DirtyWorktree,
    StateMismatch { source: Source },
    RevisionMismatch { source: Source },
    Stale { source: Source },
}

impl Issue {
    fn message(self) -> &'static str {
        match self {
            Self::DoneWithoutMerge => "lane says done, branch not merged",
            Self::MergedWhileOpen => "merged but lane open",
            Self::DirtyWorktree => "worktree has local changes",
            Self::StateMismatch { .. } => "source and lane view show different states",
            Self::RevisionMismatch { .. } => "source and lane view show different revisions",
            Self::Stale { .. } => "source observation is stale",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Fresh,
    Stale,
    Missing,
}

#[derive(Serialize)]
pub struct Evidence<'a, T> {
    pub freshness: Freshness,
    pub age_secs: Option<u64>,
    pub recorded: Option<&'a Recorded<T>>,
}

impl<T> Evidence<'_, T> {
    fn fresh(&self) -> Option<&T> {
        self.recorded
            .filter(|_| self.freshness == Freshness::Fresh)
            .map(|record| &record.value)
    }
}

#[derive(Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub issue: Issue,
    pub message: &'static str,
}

impl From<Issue> for Detail {
    fn from(issue: Issue) -> Self {
        Self {
            issue,
            message: issue.message(),
        }
    }
}

#[derive(Serialize)]
pub struct LaneReport<'a> {
    pub lane: &'a Label,
    pub view: Evidence<'a, Status>,
    pub git: Evidence<'a, GitState>,
    pub dashboard: Evidence<'a, Status>,
    pub ledger: Evidence<'a, Status>,
    pub issues: Vec<Detail>,
}

pub(super) fn compare(
    lane: &LaneSources,
    at: u64,
    stale_after: u64,
) -> Result<LaneReport<'_>, ReplayError> {
    let view = evidence(lane.view.as_ref(), at, stale_after)?;
    let git = evidence(lane.git.as_ref(), at, stale_after)?;
    let dashboard = evidence(lane.dashboard.as_ref(), at, stale_after)?;
    let ledger = evidence(lane.ledger.as_ref(), at, stale_after)?;
    let mut issues: Vec<_> = [
        (Source::View, view.freshness),
        (Source::Git, git.freshness),
        (Source::Dashboard, dashboard.freshness),
        (Source::Ledger, ledger.freshness),
    ]
    .into_iter()
    .filter(|(_, freshness)| *freshness == Freshness::Stale)
    .map(|(source, _)| Issue::Stale { source })
    .collect();

    if git
        .fresh()
        .is_some_and(|branch| branch.clean == Some(false))
    {
        issues.push(Issue::DirtyWorktree);
    }
    if let Some(status) = view.fresh() {
        if let Some(branch) = git.fresh() {
            match (status.state, &branch.integration) {
                (LaneState::Done, Integration::Unmerged) => issues.push(Issue::DoneWithoutMerge),
                (state, Integration::Merged { .. }) if state != LaneState::Done => {
                    issues.push(Issue::MergedWhileOpen);
                }
                _ => (),
            }
            compare_revision(
                status.revision.as_ref(),
                branch.tip.as_ref(),
                Source::Git,
                &mut issues,
            );
        }
        for (source, record) in [
            (Source::Dashboard, dashboard.fresh()),
            (Source::Ledger, ledger.fresh()),
        ] {
            if let Some(record) = record {
                if status.state != record.state {
                    issues.push(Issue::StateMismatch { source });
                }
                compare_revision(
                    status.revision.as_ref(),
                    record.revision.as_ref(),
                    source,
                    &mut issues,
                );
            }
        }
    }

    Ok(LaneReport {
        lane: &lane.lane,
        view,
        git,
        dashboard,
        ledger,
        issues: issues.into_iter().map(Detail::from).collect(),
    })
}

fn evidence<T>(
    recorded: Option<&Recorded<T>>,
    at: u64,
    stale_after: u64,
) -> Result<Evidence<'_, T>, ReplayError> {
    let (freshness, age_secs) = match recorded {
        Some(record) => {
            let age = at.checked_sub(record.at).ok_or(ReplayError::FutureSource)?;
            let freshness = if record.stale || age >= stale_after {
                Freshness::Stale
            } else {
                Freshness::Fresh
            };
            (freshness, Some(age))
        }
        None => (Freshness::Missing, None),
    };
    Ok(Evidence {
        freshness,
        age_secs,
        recorded,
    })
}

fn compare_revision(
    view: Option<&Label>,
    other: Option<&Label>,
    source: Source,
    issues: &mut Vec<Issue>,
) {
    if matches!(view.zip(other), Some((view, other)) if view != other) {
        issues.push(Issue::RevisionMismatch { source });
    }
}
