use fleet_types::{GuardState, Health, HostStatus, Label, ResourceReading};
use serde::Serialize;

#[derive(Serialize)]
pub struct Alert {
    host: Label,
    generation: u64,
    #[serde(flatten)]
    condition: Condition,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Condition {
    DiskBelowFloor {
        mount: Label,
        reading: u64,
        limit: u64,
    },
    LoadAboveLimit {
        reading: u64,
        limit: u64,
    },
    RamBelowFloor {
        reading: u64,
        limit: u64,
    },
    SwapAboveLimit {
        reading: u64,
        limit: u64,
    },
    GuardHeld,
    PublicationUnblocked,
    SurvivingProcesses {
        count: u32,
    },
    HostHealth {
        health: Health,
    },
}

pub fn changes(previous: Option<&HostStatus>, current: &HostStatus) -> Vec<Alert> {
    let mut alerts = Vec::new();
    let mut raise = |condition| {
        alerts.push(Alert {
            host: current.host.clone(),
            generation: current.generation,
            condition,
        });
    };
    let old = previous.and_then(|status| status.resources.as_ref());
    if let Some(resources) = &current.resources {
        for (mount, disk) in &resources.disks {
            let prior = old.and_then(|old| old.disks.get(mount));
            let prior_deficit =
                prior.and_then(|disk| disk.limit.map(|limit| limit.saturating_sub(disk.available)));
            if let Some(limit) = disk
                .limit
                .filter(|&limit| limit.saturating_sub(disk.available) > prior_deficit.unwrap_or(0))
            {
                raise(Condition::DiskBelowFloor {
                    mount: mount.clone(),
                    reading: disk.available,
                    limit,
                });
            }
        }
        if let Some((reading, limit)) = worsening(
            old.and_then(|row| row.load_milli),
            resources.load_milli,
            u64::saturating_sub,
        ) {
            raise(Condition::LoadAboveLimit { reading, limit });
        }
        if let Some((reading, limit)) = worsening(
            old.and_then(|row| row.ram_bytes),
            resources.ram_bytes,
            |ram, floor| floor.saturating_sub(ram),
        ) {
            raise(Condition::RamBelowFloor { reading, limit });
        }
        if let Some((reading, limit)) = worsening(
            old.and_then(|row| row.swap_bytes),
            resources.swap_bytes,
            u64::saturating_sub,
        ) {
            raise(Condition::SwapAboveLimit { reading, limit });
        }
    }

    if current.guard == GuardState::Held && previous.is_none_or(|old| old.guard != current.guard) {
        raise(Condition::GuardHeld);
    }
    if current.push_blocked == Some(false)
        && previous.is_none_or(|old| old.push_blocked != Some(false))
    {
        raise(Condition::PublicationUnblocked);
    }
    if current.surviving_processes > previous.map_or(0, |old| old.surviving_processes) {
        raise(Condition::SurvivingProcesses {
            count: current.surviving_processes,
        });
    }
    if severity(current.health) > previous.map_or(0, |old| severity(old.health)) {
        raise(Condition::HostHealth {
            health: current.health,
        });
    }
    alerts
}

fn worsening(
    previous: Option<ResourceReading>,
    current: Option<ResourceReading>,
    exceedance: impl Fn(u64, u64) -> u64,
) -> Option<(u64, u64)> {
    let current = current?;
    let limit = current.limit?;
    let prior = previous
        .and_then(|row| row.limit.map(|limit| exceedance(row.value, limit)))
        .unwrap_or(0);
    (exceedance(current.value, limit) > prior).then_some((current.value, limit))
}

fn severity(health: Health) -> u8 {
    match health {
        Health::Degraded => 1,
        Health::Down => 2,
        Health::Healthy | Health::Unknown => 0,
    }
}
