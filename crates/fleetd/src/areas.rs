use std::collections::{BTreeMap, BTreeSet};

use fleet_types::{Label, ScopePath};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

#[derive(Debug, thiserror::Error)]
#[error("invalid area configuration")]
pub struct AreaError;

pub struct Areas {
    names: Vec<Label>,
    globs: GlobSet,
}

impl Areas {
    pub fn compile(areas: &BTreeMap<Label, Vec<String>>) -> Result<Self, AreaError> {
        let mut names = Vec::new();
        let mut globs = GlobSetBuilder::new();
        for (name, patterns) in areas {
            if patterns.is_empty() {
                return Err(AreaError);
            }
            for pattern in patterns {
                let glob = GlobBuilder::new(pattern)
                    .literal_separator(true)
                    .build()
                    .map_err(|_| AreaError)?;
                globs.add(glob);
                names.push(name.clone());
            }
        }
        Ok(Self {
            names,
            globs: globs.build().map_err(|_| AreaError)?,
        })
    }

    /// Every path must be mapped. An overlapping path takes all matching locks.
    pub fn matching(&self, paths: &[ScopePath]) -> Option<BTreeSet<Label>> {
        if paths.is_empty() {
            return None;
        }
        let mut areas = BTreeSet::new();
        for path in paths {
            let matches = self.globs.matches(path.as_str());
            if matches.is_empty() {
                return None;
            }
            areas.extend(matches.into_iter().map(|index| self.names[index].clone()));
        }
        Some(areas)
    }
}
