use std::io::Write;
use std::path::Path;

use clap::Args;
use fleet_store::Store;
use fleet_types::{AuditData, AuditKind, CostClass, Label};
use fleetd::router::{decide, Config, NoHolds, NoMeters, Request};

#[derive(Args)]
pub struct RouteArgs {
    #[arg(long)]
    project: Label,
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
    let decision = decide(
        &config,
        Request {
            project: &args.project,
            capabilities: &args.capability,
            cost_max: args.cost_max,
        },
        &NoMeters,
        &NoHolds,
        None,
        now,
    );
    let eligible = decision.explain.iter().filter(|line| line.eligible).count() as u64;
    store.append_audit(
        now,
        Label::new("fleet")?,
        AuditKind::RouterDecision,
        args.project,
        AuditData::Route {
            chosen: decision.chosen.clone(),
            candidates: decision.explain.len() as u64,
            eligible,
        },
    )?;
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
            writeln!(out, "waiting: {}", decision.reason)?;
        }
        if args.explain {
            for line in decision.explain {
                writeln!(out, "{}: {}", line.agent, line.reasons.join(", "))?;
            }
        }
    }
    Ok(())
}
