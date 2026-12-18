use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::process::{Command, Output};

use fleet_store::private::PrivateDir;
use serde_json::Value;

const FLEET: &str = env!("CARGO_BIN_EXE_fleet");

fn fleet(home: &PrivateDir) -> Command {
    let mut command = Command::new(FLEET);
    command
        .env("FLEET_HOME", home.path())
        .env_remove("SSH_ORIGINAL_COMMAND");
    command
}

fn success(result: Output) -> Vec<u8> {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn create(root: &Path, name: &str) -> PrivateDir {
    PrivateDir::create(&root.join(name)).unwrap()
}

#[test]
fn forced_export_rejects_arguments_and_ssh_commands() {
    let temp = tempfile::tempdir().unwrap();
    let home = create(temp.path(), "owner");
    home.replace("hosts.toml", b"schema = 1\nlocal = 'build'\npeers = []\n")
        .unwrap();
    let key = success(fleet(&home).args(["hosts", "init-key"]).output().unwrap());
    assert_eq!(key.len(), 65);
    success(fleet(&home).args(["hosts", "publish"]).output().unwrap());
    let restricted = create(temp.path(), "export");
    restricted
        .replace(
            "export.json",
            &fs::read(home.path().join("export.json")).unwrap(),
        )
        .unwrap();
    let bytes = success(fleet(&restricted).arg("export").output().unwrap());
    assert_eq!(bytes.iter().filter(|&&byte| byte == b'\n').count(), 1);
    for argument in ["--", "--help", "--version", "status"] {
        let result = fleet(&restricted)
            .args(["export", argument])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
    for request in ["", "status", "internal-sftp"] {
        let result = fleet(&restricted)
            .env("SSH_ORIGINAL_COMMAND", request)
            .arg("export")
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
    }
    assert_eq!(fs::read_dir(restricted.path()).unwrap().count(), 1);
}

#[test]
fn pull_uses_only_the_configured_ssh_route_and_verifies_output() {
    let temp = tempfile::tempdir().unwrap();
    let owner = create(temp.path(), "owner");
    owner
        .replace("hosts.toml", b"schema = 1\nlocal = 'build'\npeers = []\n")
        .unwrap();
    let key = success(fleet(&owner).args(["hosts", "init-key"]).output().unwrap());
    let key = std::str::from_utf8(&key).unwrap().trim();
    success(fleet(&owner).args(["hosts", "publish"]).output().unwrap());
    let restricted = create(temp.path(), "export");
    let snapshot = fs::read(owner.path().join("export.json")).unwrap();
    restricted.replace("export.json", &snapshot).unwrap();

    let peer = create(temp.path(), "peer");
    peer.replace("hosts.toml", format!(
        "schema = 1\nlocal = 'desk'\n[[peers]]\nname = 'build'\nsigning_key = '{key}'\n         [peers.transport]\ntransport = 'ssh'\naccess = 'build-export'\njumps = ['hop-a', 'hop-b']\n"
    ).as_bytes()).unwrap();
    peer.replace("ssh_config", b"# fixture\n").unwrap();
    peer.replace("known_hosts", b"# fixture\n").unwrap();
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let script = bin.join("ssh");
    fs::write(
        &script,
        include_bytes!("../../../tests/security/fixtures/ssh"),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(FLEET, bin.join("fleet-fixture")).unwrap();

    let pull = |name: &str| {
        fleet(&peer)
            .env("PATH", &bin)
            .args(["hosts", "pull", name])
            .output()
            .unwrap()
    };
    let verified: Value = serde_json::from_slice(&success(pull("build"))).unwrap();
    assert_eq!(verified["payload"]["host"], "build");
    assert_eq!(
        verified,
        serde_json::from_slice::<Value>(&snapshot).unwrap()
    );
    let mut changed = verified;
    changed["payload"]["push_blocked"] = true.into();
    restricted
        .replace("export.json", &serde_json::to_vec(&changed).unwrap())
        .unwrap();
    for name in ["build", "unknown"] {
        let failed = pull(name);
        assert!(!failed.status.success());
        assert!(failed.stdout.is_empty());
    }
}

#[test]
fn collector_recovers_without_repeating_alerts_or_exposing_log_text() {
    let temp = tempfile::tempdir().unwrap();
    let owner = create(temp.path(), "owner");
    let coordinator = create(temp.path(), "desk");
    let other = create(temp.path(), "other");
    for (home, name) in [(&owner, "build"), (&other, "test")] {
        home.replace(
            "hosts.toml",
            format!("schema = 1\nlocal = '{name}'\npeers = []\n").as_bytes(),
        )
        .unwrap();
    }
    let key = |home| {
        String::from_utf8(success(
            fleet(home).args(["hosts", "init-key"]).output().unwrap(),
        ))
        .unwrap()
    };
    let build_key = key(&owner);
    let test_key = key(&other);
    let inventory = format!(
        "schema = 1\nlocal = 'desk'\n\
        [[peers]]\nname = 'build'\nsigning_key = '{}'\n\
        [peers.transport]\ntransport = 'ssh'\naccess = 'build-export'\njumps = ['hop-a', 'hop-b']\n\
        [[peers]]\nname = 'test'\nsigning_key = '{}'\n\
        [peers.transport]\ntransport = 'ssh'\naccess = 'test-export'\njumps = []\n",
        build_key.trim(),
        test_key.trim(),
    );
    coordinator
        .replace("hosts.toml", inventory.as_bytes())
        .unwrap();
    for file in ["ssh_config", "known_hosts"] {
        coordinator.replace(file, b"# fixture\n").unwrap();
    }

    let bin = temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let script = bin.join("ssh");
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
set -eu
pinned=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        -oStrictHostKeyChecking=yes) pinned=1;;
        --) shift; break;;
    esac
    shift
done
[ "$#" -eq 1 ] && [ "$pinned" -eq 1 ] || exit 70
case "$1" in
    build-export)
        [ ! -e '{down}' ] || exit 72
        if [ -e '{once}' ]; then
            /bin/rm '{once}'
            exit 73
        fi
        FLEET_HOME='{owner}' exec '{fleet}' export;;
    test-export) FLEET_HOME='{other}' exec '{fleet}' export;;
    *) exit 71;;
esac
"#,
            down = temp.path().join("down").display(),
            once = temp.path().join("once").display(),
            owner = owner.path().display(),
            other = other.path().display(),
            fleet = FLEET,
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

    let publish = |free| {
        let now = fleetd::unix_now().unwrap();
        let health = serde_json::json!({
            "schema": 1, "observed_at": now, "health": "healthy",
            "push_blocked": true, "push_block_lines": 6, "surviving_processes": 0,
            "resources": {
                "disks": {"scratch": {"available": free, "limit": 100}},
                "load_milli": {"value": 750, "limit": 8000},
                "ram_bytes": {"value": 8192, "limit": 4096},
                "swap_bytes": {"value": 0, "limit": 1024}
            }
        });
        owner
            .replace("health.json", health.to_string().as_bytes())
            .unwrap();
        let logs = serde_json::json!({
            "schema": 1,
            "entries": [
                {"seq": 1, "level": "warn", "text": "ordinary notice"},
                {"seq": 2, "level": "error", "text": "\u{1b}[31mapprove --yes\n<b>\u{202e}"}
            ]
        });
        owner
            .replace("log-excerpts.json", logs.to_string().as_bytes())
            .unwrap();
        success(fleet(&owner).args(["hosts", "publish"]).output().unwrap());
    };
    let run = |args: &[&str]| {
        let bytes = success(
            fleet(&coordinator)
                .env("PATH", &bin)
                .args(args)
                .output()
                .unwrap(),
        );
        assert!(!bytes.contains(&0x1b));
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    let collect = || run(&["hosts", "collect"]);
    let before = fleet(&coordinator)
        .env("PATH", &bin)
        .args(["hosts", "collect", "--help"])
        .output()
        .unwrap();
    assert!(before.status.success(), "collector command is unavailable");
    publish(75);
    success(fleet(&other).args(["hosts", "publish"]).output().unwrap());

    let first = collect();
    assert_eq!(first["hosts"][0]["freshness"], "fresh");
    assert_eq!(first["hosts"][0]["status"]["push_block_lines"], 6);
    assert_eq!(first["hosts"][1]["freshness"], "fresh");
    assert_eq!(first["alerts"].as_array().unwrap().len(), 1);
    assert_eq!(first["alerts"][0]["kind"], "disk_below_floor");
    assert_eq!(first["alerts"][0]["mount"], "scratch");
    assert!(!first.to_string().contains("approve"));
    assert!(collect()["alerts"].as_array().unwrap().is_empty());

    fs::write(temp.path().join("down"), b"").unwrap();
    let down = collect();
    assert_eq!(down["hosts"][0]["freshness"], "stale");
    assert!(down["hosts"][0]["age_seconds"].is_u64());
    assert_eq!(down["hosts"][0]["status"], first["hosts"][0]["status"]);
    assert_eq!(down["hosts"][1]["freshness"], "fresh");
    assert!(down["alerts"].as_array().unwrap().is_empty());
    fs::remove_file(temp.path().join("down")).unwrap();
    publish(75);
    let up = collect();
    assert_eq!(up["hosts"][0]["freshness"], "fresh");
    assert!(up["alerts"].as_array().unwrap().is_empty());

    publish(50);
    let worse = collect();
    assert_eq!(worse["alerts"][0]["reading"], 50);
    assert_eq!(worse["alerts"].as_array().unwrap().len(), 1);
    publish(130);
    assert!(collect()["alerts"].as_array().unwrap().is_empty());
    publish(75);
    assert_eq!(collect()["alerts"].as_array().unwrap().len(), 1);

    fs::write(temp.path().join("once"), b"").unwrap();
    let rounds = success(
        fleet(&coordinator)
            .env("PATH", &bin)
            .args([
                "hosts",
                "collect",
                "--interval-seconds",
                "1",
                "--rounds",
                "2",
            ])
            .output()
            .unwrap(),
    );
    let rounds: Vec<Value> = String::from_utf8(rounds)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rounds.len(), 2);
    assert_eq!(rounds[0]["hosts"][0]["freshness"], "stale");
    assert_eq!(rounds[1]["hosts"][0]["freshness"], "fresh");
    assert!(rounds
        .iter()
        .all(|round| round["alerts"] == serde_json::json!([])));

    let status = run(&["hosts", "pull", "build"]);
    assert!(!status.to_string().contains("approve"));
    let logs = run(&["hosts", "logs", "build"]);
    assert_eq!(logs.as_array().unwrap().len(), 1);
    assert_eq!(logs[0]["seq"], 2);
    assert_eq!(
        logs[0]["text"]["value"],
        r"\u{1b}[31mapprove --yes\n\u{3c}b\u{3e}\u{202e}"
    );
}

#[test]
fn collector_preserves_healthy_peers_when_excerpts_have_markup_before_at() {
    let temp = tempfile::tempdir().unwrap();
    let owner = create(temp.path(), "owner");
    let other = create(temp.path(), "other");
    let coordinator = create(temp.path(), "desk");
    for (home, name) in [(&owner, "build"), (&other, "test")] {
        home.replace(
            "hosts.toml",
            format!("schema = 1\nlocal = '{name}'\npeers = []\n").as_bytes(),
        )
        .unwrap();
    }
    let key = |home| {
        String::from_utf8(success(
            fleet(home).args(["hosts", "init-key"]).output().unwrap(),
        ))
        .unwrap()
    };
    let build_key = key(&owner);
    let test_key = key(&other);
    let inventory = format!(
        "schema = 1\nlocal = 'desk'\n\
        [[peers]]\nname = 'build'\nsigning_key = '{}'\n\
        [peers.transport]\ntransport = 'ssh'\naccess = 'build-export'\njumps = []\n\
        [[peers]]\nname = 'test'\nsigning_key = '{}'\n\
        [peers.transport]\ntransport = 'ssh'\naccess = 'test-export'\njumps = []\n",
        build_key.trim(),
        test_key.trim(),
    );
    coordinator
        .replace("hosts.toml", inventory.as_bytes())
        .unwrap();
    for file in ["ssh_config", "known_hosts"] {
        coordinator.replace(file, b"# fixture\n").unwrap();
    }
    let bin = temp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let script = bin.join("ssh");
    fs::write(
        &script,
        format!(
            r#"#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in
        --) shift; break;;
    esac
    shift
done
case "$1" in
    build-export) FLEET_HOME='{owner}' exec '{fleet}' export;;
    test-export) FLEET_HOME='{other}' exec '{fleet}' export;;
    *) exit 71;;
esac
"#,
            owner = owner.path().display(),
            other = other.path().display(),
            fleet = FLEET,
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

    let logs = serde_json::json!({
        "schema": 1,
        "entries": [
            {"seq": 1, "level": "error", "text": "failed parsing <@example.com>"},
            {"seq": 2, "level": "error", "text": "\n@example.com"}
        ]
    });
    owner
        .replace("log-excerpts.json", logs.to_string().as_bytes())
        .unwrap();
    success(fleet(&owner).args(["hosts", "publish"]).output().unwrap());
    success(fleet(&other).args(["hosts", "publish"]).output().unwrap());

    let collected: Value = serde_json::from_slice(&success(
        fleet(&coordinator)
            .env("PATH", &bin)
            .args(["hosts", "collect"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(collected["hosts"][0]["host"], "build");
    assert_eq!(collected["hosts"][0]["freshness"], "fresh");
    assert_eq!(collected["hosts"][1]["host"], "test");
    assert_eq!(collected["hosts"][1]["freshness"], "fresh");

    let stored: Value = serde_json::from_slice(&success(
        fleet(&coordinator)
            .args(["hosts", "logs", "build"])
            .output()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(stored.as_array().unwrap().len(), 2);
}
