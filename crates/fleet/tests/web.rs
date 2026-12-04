use std::fs;
use std::process::Command;

#[test]
fn web_command_advertises_its_local_listener() {
    let output = Command::new(env!("CARGO_BIN_EXE_fleet"))
        .args(["web", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8(output.stdout)
        .unwrap()
        .contains("127.0.0.1"));
}

#[test]
fn web_refuses_a_nonlocal_address_before_creating_a_key() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fleet"))
        .env("FLEET_HOME", home.path())
        .args(["web", "--listen", "0.0.0.0:0"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)
        .unwrap()
        .contains("127.0.0.1"));
    assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
}

#[test]
fn web_refuses_a_nonlocal_configured_address() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let config = home.path().join("web.toml");
    fs::write(&config, "listen = \"0.0.0.0:0\"\n").unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_fleet"))
        .env("FLEET_HOME", home.path())
        .args(["web", "--listen", "127.0.0.1:0"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8(output.stderr)
        .unwrap()
        .contains("127.0.0.1"));
    assert!(!home.path().join("web.key").exists());
}
