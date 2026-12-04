#[test]
fn train_does_not_spawn_processes() {
    for source in [
        include_str!("../areas.rs"),
        include_str!("mod.rs"),
        include_str!("batches.rs"),
        include_str!("review.rs"),
    ] {
        for forbidden in ["process::", "Command", "spawn(", "execve("] {
            assert!(!source.contains(forbidden), "train contains {forbidden}");
        }
    }
}
