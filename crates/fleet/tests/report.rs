use std::process::Command;

#[test]
fn report_cli_renders_both_formats_without_creating_state() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("uninitialized");
    let run = |format| {
        let result = Command::new(env!("CARGO_BIN_EXE_fleet"))
            .env("FLEET_HOME", &root)
            .args(["report", "--since", "7d", "--format", format])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.stderr.is_empty());
        result.stdout
    };
    let markdown = String::from_utf8(run("markdown")).unwrap();
    assert!(markdown.starts_with("# Fleet morning report\n"));
    assert!(markdown.contains("(no evidence)"));
    let report: serde_json::Value = serde_json::from_slice(&run("json")).unwrap();
    assert_eq!(report["schema"], 1);
    assert_eq!(
        report["sections"][0]["claims"][0]["evidence"],
        "no evidence"
    );
    assert!(!root.exists());
}
