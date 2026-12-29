//! Integration tests for CASTERM

use assert_cmd::Command;
use predicates::prelude::*;

/// Test that the binary exists and responds to --version
#[test]
fn test_version_flag() {
    let mut cmd = Command::cargo_bin("casterm").unwrap();
    cmd.arg("--version");
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("casterm"));
}

/// Test that --help works
#[test]
fn test_help_flag() {
    let mut cmd = Command::cargo_bin("casterm").unwrap();
    cmd.arg("--help");
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("terminal"));
}

/// Test that a command request uses CLI mode.
#[test]
fn test_cli_mode() {
    let mut cmd = Command::cargo_bin("casterm").unwrap();
    cmd.args(["--command", "echo CASTERM"]);
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("CASTERM"));
}

/// Test that --list-themes prints the built-in theme catalog and exits
/// before doing anything else (no UI mode detection, no config load).
#[test]
fn test_list_themes_flag() {
    let mut cmd = Command::cargo_bin("casterm").unwrap();
    cmd.arg("--list-themes");
    cmd.assert()
        .success()
        .stdout(predicate::str::contains("dracula"));
}
