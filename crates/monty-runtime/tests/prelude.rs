//! The standalone CLI requires explicit imports unless the caller enables the prelude.
#![cfg(feature = "standalone")]

use std::{
    fs,
    io::Write,
    process::{Command, Stdio},
};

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
fn file_and_interactive_file_share_the_prelude() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prelude.py");
    fs::write(&path, "print(math.sqrt(9))").unwrap();
    for args in [["--prelude", "-t"], ["--prelude", "-i"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_monty"))
            .args(args)
            .arg(&path)
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8_lossy(&output.stdout).lines().next(), Some("3.0"));
    }
}

#[test]
fn repl_without_a_script_uses_the_prelude() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_monty"))
        .arg("--prelude")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"print(json.loads('40') + 2)\nexit\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("42"));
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
