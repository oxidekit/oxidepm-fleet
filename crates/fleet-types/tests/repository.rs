use std::path::Path;
use std::process::Command;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn run_python(script: &str) {
    let executable = std::env::var_os("FLEET_PYTHON").unwrap_or_else(|| "python3".into());
    let status = Command::new(executable)
        .arg(Path::new(ROOT).join("scripts").join(script))
        .status()
        .expect("run Python repository tests");
    assert!(status.success(), "repository checks failed: {script}");
}

#[test]
fn scanner_and_drift_checks() {
    run_python("checks_test.py");
}

#[test]
fn recipe_block_extractor() {
    run_python("recipe_test.py");
}

#[test]
fn pinned_view_contract() {
    run_python("contract_test.py");
}

#[test]
fn each_crate_has_the_platform_gate() {
    let root = Path::new(ROOT);
    let gate = std::fs::read_to_string(root.join("platform.rs")).unwrap();
    for required in [
        "target_os = \"linux\"",
        "target_env = \"gnu\"",
        "target_pointer_width = \"64\"",
        "target_arch = \"x86_64\"",
        "target_arch = \"aarch64\"",
        "compile_error!",
    ] {
        assert!(gate.contains(required), "platform gate lacks {required}");
    }
    for entry in std::fs::read_dir(root.join("crates")).unwrap() {
        let source = entry.unwrap().path().join("src");
        let mut wrappers = 0;
        for file in ["lib.rs", "main.rs"] {
            let path = source.join(file);
            if path.exists() {
                wrappers += 1;
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(
                    text.contains("include!(\"../../../platform.rs\");"),
                    "platform check is missing in {}",
                    path.display()
                );
            }
        }
        assert!(wrappers > 0);
    }
}
