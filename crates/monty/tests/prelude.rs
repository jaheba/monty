//! Sandbox checkouts enable the prelude. Direct interpreter use follows Python by default.

use std::fmt::Write as _;

use monty::{MontyRepl, MontyRun};
use monty_types::{CompileOptions, ExcType, PRELUDE_MODULES, PrintWriter, ResourceTracker, SANDBOX_MODULE_NAMES};

#[test]
fn direct_runs_require_an_import() {
    let mut run = MontyRun::new("json".to_owned(), "test.py", vec![], CompileOptions::default()).unwrap();
    assert_eq!(run.run_no_limits(vec![]).unwrap_err().exc_type(), ExcType::NameError);
}

#[test]
fn vendored_module_loads_only_when_the_name_is_read() {
    let options = CompileOptions {
        prelude: true,
        ..CompileOptions::default()
    };
    let mut repl = MontyRepl::new("test.py", ResourceTracker::default(), options);
    repl.feed_run(
        "import builtins\nassert builtins.json is json\ndef f(): return textwrap.dedent('  hello')",
        vec![],
        PrintWriter::Disabled,
    )
    .unwrap();
    assert!(!repl.is_file_module_cached("textwrap"));
    repl.feed_run("f()", vec![], PrintWriter::Disabled).unwrap();
    assert!(repl.is_file_module_cached("textwrap"));
}

#[test]
fn prelude_uses_the_sandbox_module_cache() {
    let mut code = String::from("import builtins\nns = {}\nexec('from builtins import *', ns)\n");
    for name in PRELUDE_MODULES {
        assert!(SANDBOX_MODULE_NAMES.contains(name));
        writeln!(
            code,
            "module = {name}\nimport {name} as explicit\nassert module is explicit is builtins.{name} is ns['{name}']"
        )
        .unwrap();
    }
    let options = CompileOptions {
        prelude: true,
        ..CompileOptions::default()
    };
    let mut run = MontyRun::new(code, "test.py", vec![], options).unwrap();
    run.run_no_limits(vec![]).unwrap();
}
