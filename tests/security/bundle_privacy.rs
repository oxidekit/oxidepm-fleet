use super::{git, git_command, success, Fixture, BUNDLE, SIDECAR};
use fleet_fed::sign::HostKey;
use std::fs;

fn contains(data: &[u8], canary: &str) -> bool {
    data.windows(canary.len())
        .any(|part| part == canary.as_bytes())
}

#[test]
fn bundle_metadata_stays_out_of_receipts_and_fleet_state() {
    let fixture = Fixture::new();
    let fixture_key = HostKey::load(&fixture.producer.home).unwrap().public_key();
    let canary = format!("bundle-metadata-{fixture_key}");
    let clean = |data: &[u8], surface: &str| {
        assert!(
            !contains(data, &canary),
            "private metadata reached {surface}"
        );
    };

    fs::write(fixture.producer.repo.join("work.txt"), "work\n").unwrap();
    git(&fixture.producer.repo, &["add", "--", "work.txt"]);
    success(
        git_command(&fixture.producer.repo)
            .env("GIT_AUTHOR_NAME", &canary)
            .args(["commit", "-qm", &format!("Update fixture {canary}")])
            .output()
            .unwrap(),
    );
    let commit = git(&fixture.producer.repo, &["show", "-s", "--format=%an%n%s"]);
    assert!(contains(&commit, &canary));

    let created = fixture.create(&fixture.base);
    clean(&created.stdout, "create stdout");
    clean(&created.stderr, "create stderr");
    assert!(success(created).starts_with(b"created\n"));
    fixture.transfer();
    let verified = fixture.verify(&fixture.base, "50000", "100");
    clean(&verified.stdout, "verify stdout");
    clean(&verified.stderr, "verify stderr");
    assert!(success(verified).starts_with(b"verified,"));

    for host in [&fixture.producer, &fixture.receiver] {
        let audit = host.audit();
        assert_eq!(audit.len(), 1);
        assert!(audit[0]["data"]["digest"].as_str().is_some());
        clean(&serde_json::to_vec(&audit).unwrap(), "bundle audit");
        clean(
            &fs::read(host.transfer.path().join(SIDECAR)).unwrap(),
            "digest sidecar",
        );
        assert!(host.transfer.path().join(BUNDLE).is_file());

        for entry in fs::read_dir(host.home.path()).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                clean(&fs::read(entry.path()).unwrap(), "Fleet home");
            }
        }
        for format in ["markdown", "json"] {
            let report = host
                .fleet()
                .args(["report", "--since", "1d", "--format", format])
                .output()
                .unwrap();
            clean(&report.stderr, "report stderr");
            clean(&success(report), "morning report");
        }
        let publish = host.fleet().args(["hosts", "publish"]).output().unwrap();
        clean(&publish.stderr, "publish stderr");
        clean(&success(publish), "publish receipt");
        let output = host.fleet().arg("export").output().unwrap();
        clean(&output.stderr, "export stderr");
        let export = success(output);
        clean(&export, "signed export");
        let record: serde_json::Value = serde_json::from_slice(&export).unwrap();
        assert!(record["payload"]["host"].as_str().is_some());
    }
}
