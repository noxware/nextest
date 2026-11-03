// Copyright (c) The nextest Contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

use crate::temp_project::TempProject;
use integration_tests::{
    env::{TestEnvInfo, set_env_vars_for_test},
    nextest_cli::CargoNextestCli,
};
use nextest_metadata::NextestExitCode;
use std::fs;

fn cli(env: &TestEnvInfo, project: &TempProject, mode: &str) -> CargoNextestCli {
    let config = project.temp_root().join("persistent.toml");
    fs::write(
        &config,
        format!(
            r#"
experimental = ["wrapper-scripts"]
[scripts.wrapper.cache]
command = {:?}
persistent = true
[[profile.default.scripts]]
filter = "all()"
run-wrapper = "cache"
"#,
            env!("CARGO_BIN_EXE_persistent-wrapper")
        ),
    )
    .unwrap();
    let mut cli = CargoNextestCli::for_test(env);
    cli.args([
        "--manifest-path",
        project.manifest_path().as_str(),
        "--config-file",
        config.as_str(),
    ])
    .env("PERSISTENT_MODE", mode)
    .env("PERSISTENT_AUDIT", project.temp_root().join("audit"));
    cli
}

#[test]
fn persistent_hits_have_output_and_one_server_per_run() {
    let env = set_env_vars_for_test();
    let project = TempProject::new(&env).unwrap();
    // These tests fail if executed, so passing proves that a hit bypasses spawning.
    let result = cli(&env, &project, "hit")
        .args([
            "run",
            "-E",
            "binary(=basic) & (test(=test_failure_assert) | test(=test_failure_error))",
            "--success-output",
            "immediate",
        ])
        .output();
    let text = String::from_utf8_lossy(&result.stderr);
    assert_eq!(text.matches("cached stdout").count(), 2, "{text}");
    assert_eq!(text.matches("cached stderr").count(), 2, "{text}");
    assert!(text.contains("wrapper: 2 cached"), "{text}");
    let audit = fs::read_to_string(project.temp_root().join("audit")).unwrap();
    assert_eq!(audit.lines().filter(|l| l.starts_with("start ")).count(), 1);
    assert_eq!(audit.matches("\"type\":\"lookup\"").count(), 2);
    assert!(
        audit.ends_with("eof\n"),
        "server sees EOF and exits before nextest returns: {audit}"
    );
}

#[test]
fn persistent_wrapper_misses_keep_execution_retries_and_stress() {
    let env = set_env_vars_for_test();
    let project = TempProject::new(&env).unwrap();
    cli(&env, &project, "run")
        .args([
            "run",
            "-E",
            "binary(=basic) & test(=test_success)",
            "--stress-count",
            "2",
        ])
        .output();
    let audit = fs::read_to_string(project.temp_root().join("audit")).unwrap();
    assert_eq!(audit.lines().filter(|l| l.starts_with("start ")).count(), 1);
    assert_eq!(audit.matches("\"force\":true").count(), 2);
    assert_eq!(audit.matches("\"passed\":true").count(), 2);
    fs::remove_file(project.temp_root().join("audit")).unwrap();
    let failed = cli(&env, &project, "run")
        .unchecked(true)
        .args([
            "run",
            "-E",
            "binary(=basic) & test(=test_failure_assert)",
            "--retries",
            "1",
        ])
        .output();
    assert_eq!(
        failed.exit_status.code(),
        Some(NextestExitCode::TEST_RUN_FAILED)
    );
    let audit = fs::read_to_string(project.temp_root().join("audit")).unwrap();
    assert_eq!(audit.matches("\"force\":true").count(), 1);
    assert_eq!(audit.matches("\"passed\":false").count(), 2);
}

#[test]
fn persistent_wrapper_errors_do_not_become_cached_passes() {
    let env = set_env_vars_for_test();
    let project = TempProject::new(&env).unwrap();
    for mode in ["exit", "invalid"] {
        let result = cli(&env, &project, mode)
            .unchecked(true)
            .args(["run", "-E", "binary(=basic) & test(=test_success)"])
            .output();
        assert_eq!(
            result.exit_status.code(),
            Some(NextestExitCode::TEST_RUN_FAILED),
            "{mode}"
        );
        let text = String::from_utf8_lossy(&result.stderr);
        assert!(text.contains("persistent run wrapper"), "{text}");
    }
}

#[test]
fn persistent_wrapper_responses_can_arrive_out_of_order() {
    let env = set_env_vars_for_test();
    let project = TempProject::new(&env).unwrap();
    let result = cli(&env, &project, "reverse")
        .args([
            "run",
            "-j",
            "2",
            "-E",
            "binary(=basic) & (test(=test_failure_assert) | test(=test_failure_error))",
        ])
        .output();
    let text = String::from_utf8_lossy(&result.stderr);
    for name in ["test_failure_assert", "test_failure_error"] {
        let line = text.lines().find(|line| line.ends_with(name)).unwrap();
        assert!(line.contains(&format!("({name})")), "{line}");
    }
}

#[cfg(unix)]
#[test]
fn cancelling_a_pending_lookup_closes_the_server() {
    let env = set_env_vars_for_test();
    let project = TempProject::new(&env).unwrap();
    let result = cli(&env, &project, "hang")
        .unchecked(true)
        .args(["run", "-E", "binary(=basic) & test(=test_success)"])
        .output();
    assert!(!result.exit_status.success());
    let text = String::from_utf8_lossy(&result.stderr);
    assert!(text.contains("Cancelling due to interrupt"), "{text}");
    let audit = fs::read_to_string(project.temp_root().join("audit")).unwrap();
    assert!(audit.ends_with("eof\n"), "{audit}");
}
