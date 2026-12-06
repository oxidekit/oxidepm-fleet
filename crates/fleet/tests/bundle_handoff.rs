use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use fleet_store::{private::PrivateDir, Store};
use serde_json::Value;

#[path = "../../../tests/security/bundle_privacy.rs"]
mod bundle_privacy;

const FLEET: &str = env!("CARGO_BIN_EXE_fleet");
const BRANCH: &str = "refs/heads/work";
const AUTHOR: &str = "dev@example.org";
const DATE: &str = "2026-03-01T00:00:00Z";
const BUNDLE: &str = "change.bundle";
const SIDECAR: &str = "change.bundle.sha256";

struct Host {
    home: PrivateDir,
    repo: PathBuf,
    transfer: PrivateDir,
}

impl Host {
    fn new(root: &Path, name: &str) -> Self {
        let home = PrivateDir::create(&root.join(name)).unwrap();
        let repo = home.path().join("repo");
        let transfer = PrivateDir::create(&home.path().join("transfer")).unwrap();
        Self {
            home,
            repo,
            transfer,
        }
    }

    fn fleet(&self) -> Command {
        let mut command = Command::new(FLEET);
        command
            .env("FLEET_HOME", self.home.path())
            .env("HOME", self.home.path())
            .env("OXIDEPM_HOME", self.home.path().join("oxidepm"))
            .env_remove("SSH_ORIGINAL_COMMAND");
        command
    }

    fn set_peer(&self, name: &str, peer: &str, key: &str) {
        self.home
            .replace(
                "hosts.toml",
                format!(
                    "schema = 1\nlocal = '{name}'\n[[peers]]\nname = '{peer}'\n\
                     signing_key = '{key}'\n[peers.transport]\ntransport = 'ssh'\naccess = '{peer}-export'\njumps = []\n"
                )
                .as_bytes(),
            )
            .unwrap();
    }

    fn audit(&self) -> Vec<Value> {
        let mut store = Store::open_read_only(self.home.path()).unwrap();
        let records = store.audit_entries(32).unwrap();
        assert_eq!(store.verify_chain().unwrap(), records.len() as u64);
        records
            .iter()
            .map(|entry| serde_json::to_value(entry).unwrap())
            .collect()
    }
}

struct Fixture {
    root: tempfile::TempDir,
    producer: Host,
    receiver: Host,
    base: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let producer = Host::new(root.path(), "build");
        let receiver = Host::new(root.path(), "desk");
        let signing_key = |host: &Host| {
            String::from_utf8(success(
                host.fleet().args(["hosts", "init-key"]).output().unwrap(),
            ))
            .unwrap()
        };
        producer.set_peer("build", "desk", signing_key(&receiver).trim());
        receiver.set_peer("desk", "build", signing_key(&producer).trim());

        fs::create_dir(&producer.repo).unwrap();
        git(&producer.repo, &["init", "-q", "-b", "work"]);
        commit(&producer.repo, "base.txt", "base\n", AUTHOR, DATE);
        let base = oid(&producer.repo);
        git(
            producer.home.path(),
            &[
                "clone",
                "--quiet",
                "--no-hardlinks",
                "--",
                producer.repo.to_str().unwrap(),
                receiver.repo.to_str().unwrap(),
            ],
        );
        Self {
            root,
            producer,
            receiver,
            base,
        }
    }

    fn create(&self, base: &str) -> Output {
        self.producer
            .fleet()
            .args(["handoff", "bundle", "create", "--peer", "desk", "--repo"])
            .arg(&self.producer.repo)
            .args(["--base", base, "--branch", BRANCH, "--out"])
            .arg(self.producer.transfer.path().join(BUNDLE))
            .output()
            .unwrap()
    }

    fn transfer(&self) {
        let ssh = self.root.path().join("ssh");
        fs::write(
            &ssh,
            r#"#!/bin/sh
set -eu
[ "$#" -eq 3 ] && [ "$1" = -nT ] && [ "$2" = -- ] || exit 71
case "$3" in
    build-bundle) exec /bin/cat "$SOURCE/change.bundle";;
    build-digest) exec /bin/cat "$SOURCE/change.bundle.sha256";;
    *) exit 72;;
esac
"#,
        )
        .unwrap();
        for (name, alias) in [(BUNDLE, "build-bundle"), (SIDECAR, "build-digest")] {
            let bytes = success(
                Command::new("/bin/sh")
                    .arg(&ssh)
                    .env_clear()
                    .env("SOURCE", self.producer.transfer.path())
                    .args(["-nT", "--", alias])
                    .output()
                    .unwrap(),
            );
            self.receiver.transfer.replace(name, &bytes).unwrap();
        }
    }

    fn verify(&self, base: &str, bytes: &str, lines: &str) -> Output {
        self.receiver
            .fleet()
            .args(["handoff", "bundle", "verify", "--peer", "build", "--repo"])
            .arg(&self.receiver.repo)
            .args([
                "--base",
                base,
                "--branch",
                BRANCH,
                "--author",
                AUTHOR,
                "--date-min",
                "2026-01-01T00:00:00Z",
                "--date-max",
                "2026-12-31T23:59:59Z",
                "--max-bytes",
                bytes,
                "--max-lines",
                lines,
                "--frozen",
                "frozen/**",
            ])
            .arg(self.receiver.transfer.path().join(BUNDLE))
            .output()
            .unwrap()
    }

    fn ready(&self) {
        success(self.create(&self.base));
        self.transfer();
    }

    fn reject(&self, base: &str, bytes: &str, lines: &str, reason: &str) {
        let result = self.verify(base, bytes, lines);
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(message.contains(reason), "{message}");
        let audit = self.receiver.audit();
        assert_eq!(audit.len(), 1, "{audit:?}");
        assert_eq!(audit[0]["kind"], "handoff.bundle-rejected");
        assert_eq!(audit[0]["data"]["reason"], reason);
    }
}

fn success(result: Output) -> Vec<u8> {
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("/usr/bin/git");
    command
        .current_dir(dir)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Developer")
        .env("GIT_COMMITTER_NAME", "Developer")
        .env("GIT_AUTHOR_EMAIL", AUTHOR)
        .env("GIT_COMMITTER_EMAIL", AUTHOR)
        .env("GIT_AUTHOR_DATE", DATE)
        .env("GIT_COMMITTER_DATE", DATE);
    command
}

fn git(dir: &Path, args: &[&str]) -> Vec<u8> {
    success(git_command(dir).args(args).output().unwrap())
}

fn oid(dir: &Path) -> String {
    String::from_utf8(git(dir, &["rev-parse", "HEAD"]))
        .unwrap()
        .trim()
        .to_owned()
}

fn commit(dir: &Path, path: &str, contents: &str, author: &str, date: &str) {
    let file = dir.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, contents).unwrap();
    git(dir, &["add", "--", path]);
    success(
        git_command(dir)
            .env("GIT_AUTHOR_EMAIL", author)
            .env("GIT_AUTHOR_DATE", date)
            .args(["commit", "-qm", "Update fixture"])
            .output()
            .unwrap(),
    );
}

#[test]
fn verifies_the_copied_bundle_and_audits_both_hosts() {
    let fixture = Fixture::new();
    commit(&fixture.producer.repo, "work.txt", "work\n", AUTHOR, DATE);
    fixture.ready();
    let before = git(&fixture.receiver.repo, &["for-each-ref"]);
    let config = fs::read(fixture.receiver.repo.join(".git/config")).unwrap();
    let response = success(fixture.verify(&fixture.base, "50000", "100"));
    let response = String::from_utf8(response).unwrap();
    assert!(response.contains("verified, ready for the owner to push"));
    assert!(response.contains("Fetch remote-tracking refs first"));
    assert_eq!(git(&fixture.receiver.repo, &["for-each-ref"]), before);
    assert_eq!(
        fs::read(fixture.receiver.repo.join(".git/config")).unwrap(),
        config
    );
    assert_eq!(oid(&fixture.receiver.repo), fixture.base);

    let producer = fixture.producer.audit();
    let receiver = fixture.receiver.audit();
    assert_eq!(producer.len(), 1);
    assert_eq!(receiver.len(), 1);
    assert_eq!(producer[0]["kind"], "handoff.bundle-created");
    assert_eq!(receiver[0]["kind"], "handoff.bundle-verified");
    assert_eq!(producer[0]["data"]["peer"], "desk");
    assert_eq!(receiver[0]["data"]["peer"], "build");
    assert_eq!(producer[0]["data"]["digest"], receiver[0]["data"]["digest"]);
    assert!(receiver[0]["data"]["digest"].as_str().is_some());
    assert!(!fs::read_dir(fixture.receiver.home.path())
        .unwrap()
        .any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".bundle-")));
}

#[test]
fn refuses_copied_bytes_that_do_not_match_the_sidecar() {
    let fixture = Fixture::new();
    commit(&fixture.producer.repo, "work.txt", "work\n", AUTHOR, DATE);
    fixture.ready();
    fixture
        .receiver
        .transfer
        .replace(BUNDLE, b"damaged\n")
        .unwrap();
    fixture.reject(&fixture.base, "1", "1", "digest-mismatch");
}

#[test]
fn refuses_a_bundle_when_prerequisites_are_missing() {
    let fixture = Fixture::new();
    commit(&fixture.producer.repo, "extra.txt", "extra\n", AUTHOR, DATE);
    let missing = oid(&fixture.producer.repo);
    commit(&fixture.producer.repo, "work.txt", "work\n", AUTHOR, DATE);
    success(fixture.create(&missing));
    fixture.transfer();
    fixture.reject(&fixture.base, "50000", "100", "bundle-verify");
}

#[test]
fn refuses_a_bundle_from_a_different_base() {
    let fixture = Fixture::new();
    commit(&fixture.producer.repo, "work.txt", "work\n", AUTHOR, DATE);
    commit(&fixture.receiver.repo, "other.txt", "other\n", AUTHOR, DATE);
    fixture.ready();
    fixture.reject(&oid(&fixture.receiver.repo), "50000", "100", "wrong-base");
}

#[test]
fn checks_the_author_of_every_new_commit() {
    let fixture = Fixture::new();
    commit(
        &fixture.producer.repo,
        "other.txt",
        "other\n",
        "other@example.org",
        DATE,
    );
    commit(&fixture.producer.repo, "work.txt", "work\n", AUTHOR, DATE);
    fixture.ready();
    fixture.reject(&fixture.base, "50000", "100", "wrong-author");
}

#[test]
fn checks_the_date_of_every_new_commit() {
    let fixture = Fixture::new();
    commit(
        &fixture.producer.repo,
        "other.txt",
        "other\n",
        AUTHOR,
        "2025-10-01T00:00:00Z",
    );
    commit(&fixture.producer.repo, "work.txt", "work\n", AUTHOR, DATE);
    fixture.ready();
    fixture.reject(&fixture.base, "50000", "100", "date-outside-window");
}

#[test]
fn refuses_a_bundle_over_the_transfer_ceiling() {
    let fixture = Fixture::new();
    commit(&fixture.producer.repo, "work.txt", "work\n", AUTHOR, DATE);
    fixture.ready();
    fixture.reject(&fixture.base, "1", "100", "size-limit");
}

#[test]
fn refuses_a_tip_over_the_line_ceiling() {
    let fixture = Fixture::new();
    commit(&fixture.producer.repo, "work.txt", "one\ntwo", AUTHOR, DATE);
    fixture.ready();
    fixture.reject(&fixture.base, "50000", "2", "size-limit");
}

#[test]
fn refuses_a_frozen_change_even_if_a_later_commit_reverts_it() {
    let fixture = Fixture::new();
    commit(
        &fixture.producer.repo,
        "frozen/rules.txt",
        "rules\n",
        AUTHOR,
        DATE,
    );
    git(&fixture.producer.repo, &["rm", "-q", "frozen/rules.txt"]);
    git(
        &fixture.producer.repo,
        &["commit", "-qm", "Restore fixture"],
    );
    fixture.ready();
    fixture.reject(&fixture.base, "50000", "100", "frozen-path");
}

#[test]
fn bundle_commands_cannot_publish_refs() {
    assert!(Command::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../ci/security-gates.sh"
    ))
    .status()
    .unwrap()
    .success());
}
