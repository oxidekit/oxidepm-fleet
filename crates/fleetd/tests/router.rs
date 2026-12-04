use std::process::Command;

use fleet_types::{CostClass, Label, MeterWindow, Text};
use fleetd::router::{
    decide, Block, Config, HoldSource, Meter, MeterSource, NoHolds, Request, Sticky,
};
use serde_json::Value;

const SAMPLE: &str = include_str!("fixtures/fleet.toml");
const NOW: u64 = 4000;

fn label(value: &str) -> Label {
    Label::new(value).unwrap()
}

struct Meters(Meter, Meter);

impl MeterSource for Meters {
    fn meter(&self, account: &Label, _: MeterWindow, _: u64) -> Meter {
        if account.as_str() == "slot-a" {
            self.0
        } else {
            self.1
        }
    }
}

struct Holds(bool, bool);

impl HoldSource for Holds {
    fn project(&self, _: &Label, _: u64) -> Option<Block> {
        self.0.then(block)
    }

    fn account(&self, account: &Label, _: u64) -> Option<Block> {
        (self.1 && account.as_str() == "slot-b").then(block)
    }
}

fn block() -> Block {
    Block {
        reason: Text::new("operator pause").unwrap(),
        until: Some(NOW + 1),
    }
}

#[test]
fn refuses_cross_owner_accounts_and_invalid_aliases_at_load() {
    let cross_owner = SAMPLE.replace(
        "label = \"slot-b\"\nowner = \"operator\"",
        "label = \"slot-b\"\nowner = \"neighbor\"",
    );
    let error = Config::parse(&cross_owner).err().unwrap();
    assert!(error
        .to_string()
        .contains("refusing to route across owners"));
    for input in [
        SAMPLE.replace(
            "name = \"sample\"\nowner = \"operator\"",
            "name = \"sample\"\nowner = \"typo\"",
        ),
        SAMPLE.replace("account = \"slot-b\"", "account = \"SLOT-B\""),
        SAMPLE.replace("account = \"slot-b\"", "account = \"path/slot-b\""),
        SAMPLE.replace("account = \"slot-b\"", "account = \"x@example.invalid\""),
        SAMPLE.replace("account = \"slot-b\"", "account = \"missing\""),
        format!("{SAMPLE}\nfallback = \"other-owner\""),
        format!("{SAMPLE}\n[[account]]\nlabel = \"slot-b\"\nowner = \"operator\""),
    ] {
        assert!(Config::parse(&input).is_err());
    }
}

#[test]
fn config_schema_limits_project_routing_to_its_allowed_agents() {
    let schema: Value =
        serde_json::from_str(include_str!("../../../config/fleet.schema.json")).unwrap();
    let project = &schema["$defs"]["project"];
    assert_eq!(project["additionalProperties"], false);
    assert_eq!(
        project["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["allowed_agents", "name", "owner"]
    );
}

#[test]
fn route_decision_table_covers_quota_sticky_cost_capability_and_holds() {
    let config = Config::parse(SAMPLE).unwrap();
    let project = label("sample");
    let sticky = |age| Sticky {
        agent: label("thorough"),
        chosen_at: NOW - age,
    };
    let cases = [
        (
            "quota limit",
            Meters(Meter::Fresh(1.0), Meter::Fresh(85.0)),
            Holds(false, false),
            None,
            "rust",
            CostClass::High,
            Some("thorough"),
        ),
        (
            "account held",
            Meters(Meter::Unknown, Meter::Unknown),
            Holds(false, true),
            None,
            "rust",
            CostClass::High,
            Some("thorough"),
        ),
        (
            "project held",
            Meters(Meter::Unknown, Meter::Unknown),
            Holds(true, false),
            None,
            "rust",
            CostClass::High,
            None,
        ),
        (
            "missing capability",
            Meters(Meter::Unknown, Meter::Unknown),
            Holds(false, false),
            None,
            "docs",
            CostClass::High,
            Some("thorough"),
        ),
        (
            "sticky",
            Meters(Meter::Unknown, Meter::Unknown),
            Holds(false, false),
            Some(sticky(3599)),
            "rust",
            CostClass::High,
            Some("thorough"),
        ),
        (
            "quota unknown",
            Meters(Meter::Unknown, Meter::Unknown),
            Holds(false, false),
            Some(sticky(3600)),
            "rust",
            CostClass::High,
            Some("quick"),
        ),
        (
            "quota stale",
            Meters(Meter::Stale(Some(2.0)), Meter::Unknown),
            Holds(false, false),
            Some(sticky(0)),
            "rust",
            CostClass::High,
            Some("quick"),
        ),
        (
            "cost limit",
            Meters(Meter::Unknown, Meter::Unknown),
            Holds(false, false),
            None,
            "docs",
            CostClass::Low,
            None,
        ),
        (
            "missing capability",
            Meters(Meter::Unknown, Meter::Unknown),
            Holds(false, false),
            None,
            "native",
            CostClass::High,
            None,
        ),
    ];
    for (why, meters, holds, sticky, capability, cost_max, chosen) in cases {
        let decision = decide(
            &config,
            Request {
                project: &project,
                capabilities: &[label(capability)],
                cost_max,
            },
            &meters,
            &holds,
            sticky.as_ref(),
            NOW,
        );
        assert_eq!(
            decision.chosen.as_ref().map(Label::as_str),
            chosen,
            "{why}: {decision:?}"
        );
        assert_eq!(
            decision
                .explain
                .iter()
                .map(|line| line.agent.as_str())
                .collect::<Vec<_>>(),
            ["thorough", "quick"]
        );
        assert!(
            decision
                .explain
                .iter()
                .any(|line| line.reasons.contains(&why)),
            "{decision:?}"
        );
        if why == "project held" {
            assert_eq!(decision.reason, "operator pause");
            assert_eq!(decision.until, Some(NOW + 1));
        }
    }
}

#[test]
fn optional_stale_meters_preserve_the_quota_limit() {
    let config = Config::parse(&format!(
        "{SAMPLE}\n[router]\nallow_stale_meters = true\nprefer = \"first\""
    ))
    .unwrap();
    let project = label("sample");
    let route = |used| {
        decide(
            &config,
            Request {
                project: &project,
                capabilities: &[],
                cost_max: CostClass::High,
            },
            &Meters(Meter::Stale(Some(used)), Meter::Unknown),
            &NoHolds,
            None,
            NOW,
        )
        .chosen
        .unwrap()
    };
    assert_eq!(route(84.0).as_str(), "thorough");
    assert_eq!(route(85.0).as_str(), "quick");
}

#[test]
fn either_quota_window_can_rule_out_an_account() {
    struct Windows;
    impl MeterSource for Windows {
        fn meter(&self, account: &Label, window: MeterWindow, _: u64) -> Meter {
            if account.as_str() == "slot-b" && window == MeterWindow::Days7 {
                Meter::Fresh(90.0)
            } else {
                Meter::Unknown
            }
        }
    }
    let config = Config::parse(SAMPLE).unwrap();
    let decision = decide(
        &config,
        Request {
            project: &label("sample"),
            capabilities: &[],
            cost_max: CostClass::High,
        },
        &Windows,
        &NoHolds,
        None,
        NOW,
    );
    assert_eq!(decision.chosen.unwrap().as_str(), "thorough");
    assert!(decision.explain[1].reasons.contains(&"quota limit"));
}

#[test]
fn router_does_not_reference_authentication_files() {
    assert!(Command::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../scripts/grep-gates.sh"
    ))
    .status()
    .unwrap()
    .success());
}
