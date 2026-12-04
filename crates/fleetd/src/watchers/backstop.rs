use serde::Serialize;

use super::{Condition, Policy};

pub(super) struct Backstop {
    last_planner_at: u64,
}

#[derive(Serialize)]
pub struct QueueHealth {
    pub free_slots: u16,
    pub ready_plans: u32,
    pub target_plans: u64,
    pub planner_idle_secs: u64,
}

impl Backstop {
    pub(super) fn new(start: u64) -> Self {
        Self {
            last_planner_at: start,
        }
    }

    pub(super) fn observe(
        &mut self,
        policy: &Policy,
        at: u64,
        free_slots: u16,
        ready_plans: u32,
        planner_ran: bool,
    ) -> (QueueHealth, impl Iterator<Item = Condition>) {
        if planner_ran {
            self.last_planner_at = at;
        }
        let planner_idle_secs = at - self.last_planner_at;
        let target_plans = u64::from(free_slots) * u64::from(policy.plans_per_slot.get());
        let conditions = [
            (u64::from(ready_plans) < target_plans).then_some(Condition::PlanQueueShort),
            (planner_idle_secs >= policy.planner_idle_secs.get()).then_some(Condition::PlannerIdle),
        ];
        (
            QueueHealth {
                free_slots,
                ready_plans,
                target_plans,
                planner_idle_secs,
            },
            conditions.into_iter().flatten(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_targets_do_not_overflow_and_zero_slots_need_no_plans() {
        let policy = Policy {
            plans_per_slot: u32::MAX.try_into().unwrap(),
            planner_idle_secs: 10.try_into().unwrap(),
            loop_attempts: 3.try_into().unwrap(),
            stale_after_secs: 5.try_into().unwrap(),
        };
        let mut backstop = Backstop::new(1);
        let (health, conditions) = backstop.observe(&policy, 1, u16::MAX, u32::MAX, false);
        assert_eq!(
            health.target_plans,
            u64::from(u16::MAX) * u64::from(u32::MAX)
        );
        assert_eq!(
            conditions.collect::<Vec<_>>(),
            vec![Condition::PlanQueueShort]
        );
        let (health, conditions) = backstop.observe(&policy, 2, 0, 0, false);
        assert_eq!(health.target_plans, 0);
        assert_eq!(conditions.count(), 0);
    }
}
