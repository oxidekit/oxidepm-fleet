use std::io::Write;
use std::path::Path;

use clap::Args;
use fleet_store::Store;
use fleet_types::{AuditData, CostClass, Label, StickyRecord};
use fleetd::{
    holds::RoutingHolds,
    presence::MeterReader,
    router::{decide, Config, Request, Sticky},
};

#[derive(Args)]
pub struct RouteArgs {
    #[arg(long)]
    project: Label,
    #[arg(long)]
    lane: Option<Label>,
    #[arg(long)]
    capability: Vec<Label>,
    #[arg(long, default_value = "high")]
    cost_max: CostClass,
    #[arg(long)]
    json: bool,
    #[arg(long)]
    explain: bool,
}

pub fn run(
    args: RouteArgs,
    root: &Path,
    store: &mut Store,
    now: u64,
    mut out: impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::load(root)?;
    let lane = args.lane.unwrap_or_else(|| args.project.clone());
    let mut meters = MeterReader::open(root)?;
    meters.refresh(now);
    let mut decision = None;
    for _ in 0..3 {
        let inputs = store.routing_inputs(&lane, &args.project, now)?;
        let sticky = inputs.sticky.as_ref().map(|row| Sticky {
            agent: row.agent.clone(),
            chosen_at: row.chosen_at,
        });
        let current = decide(
            &config,
            Request {
                project: &args.project,
                capabilities: &args.capability,
                cost_max: args.cost_max,
            },
            &meters,
            &RoutingHolds {
                panel: &inputs.holds,
                lane: &lane,
            },
            sticky.as_ref(),
            now,
        );
        let eligible = current.explain.iter().filter(|line| line.eligible).count() as u64;
        let data = AuditData::Route {
            chosen: current.chosen.clone(),
            candidates: current.explain.len() as u64,
            eligible,
        };
        let selection = current
            .chosen
            .as_ref()
            .and_then(|id| config.agent(id))
            .map(|agent| StickyRecord {
                lane: lane.clone(),
                agent: agent.id.clone(),
                account: agent.account.clone(),
                chosen_at: sticky
                    .as_ref()
                    .filter(|_| current.reason == "sticky")
                    .map_or(now, |row| row.chosen_at),
            });
        if store.commit_route(&inputs, &lane, args.project.clone(), selection, data, now)? {
            decision = Some(current);
            break;
        }
    }
    let decision = decision.ok_or("holds changed while routing; retry the route command")?;
    if args.json {
        serde_json::to_writer(&mut out, &decision)?;
        writeln!(out)?;
    } else {
        if let Some(agent) = decision.chosen {
            let unknown = decision
                .explain
                .iter()
                .any(|line| line.selected && line.reasons.contains(&"quota unknown"));
            let warning = if unknown { " (quota unknown)" } else { "" };
            writeln!(out, "{agent} ({}){warning}", decision.reason)?;
        } else {
            if let Some(until) = decision.until {
                writeln!(out, "waiting: {} (until {until})", decision.reason)?;
            } else {
                writeln!(out, "waiting: {}", decision.reason)?;
            }
        }
        if args.explain {
            for line in decision.explain {
                writeln!(out, "{}: {}", line.agent, line.reasons.join(", "))?;
            }
        }
    }
    Ok(())
}
