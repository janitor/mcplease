use std::process::Command;

#[test]
fn stats_is_not_a_cli_subcommand() {
    let output = Command::new(env!("CARGO_BIN_EXE_mcplease"))
        .arg("stats")
        .arg("--help")
        .output()
        .expect("failed to run mcplease");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unrecognized subcommand 'stats'"));
}
