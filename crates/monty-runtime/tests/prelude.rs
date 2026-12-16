//! The standalone CLI requires explicit imports unless the caller enables the prelude.
#![cfg(feature = "standalone")]

use std::process::Command;

#[test]
fn command_and_type_checker_share_the_prelude() {
    let code = "print(json.loads('42'))";
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_monty"))
            .args(args)
            .args(["-c", code])
            .output()
            .unwrap()
    };
    let default = run(&[]);
    assert!(!default.status.success());
    assert!(String::from_utf8_lossy(&default.stderr).contains("NameError"));

    let checked = run(&["--prelude", "--type-check"]);
    assert!(checked.status.success());
    assert!(String::from_utf8_lossy(&checked.stderr).contains("type check passed"));
    assert_eq!(String::from_utf8_lossy(&checked.stdout).trim(), "42");

    let interactive = run(&["--prelude", "-i"]);
    assert!(interactive.status.success());
    assert_eq!(String::from_utf8_lossy(&interactive.stdout).lines().next(), Some("42"));
}

#[test]
fn subprocess_gets_its_prelude_from_the_client() {
    let output = Command::new(env!("CARGO_BIN_EXE_monty"))
        .args(["--prelude", "subprocess"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be combined with --prelude"));
}
