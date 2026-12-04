use std::fs;
use std::os::unix::fs::PermissionsExt;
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
        format!(
            r#"#!/bin/sh
set -eu
pinned=0
batch=0
terminal=0
while [ "$1" != -J ]; do
    case "$1" in
        -oStrictHostKeyChecking=yes) pinned=1;;
        -oBatchMode=yes) batch=1;;
        -nT) terminal=1;;
        --) exit 71;;
    esac
    shift
done
[ "$pinned$batch$terminal" = 111 ] || exit 73
[ "$#" -eq 4 ] && [ "$2" = hop-a,hop-b ] && [ "$3" = -- ] && [ "$4" = build-export ] || exit 72
FLEET_HOME='{}' exec '{}' export
"#,
            restricted.path().display(),
            FLEET
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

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
