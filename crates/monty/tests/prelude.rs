//! Sandbox checkouts enable the prelude. Direct interpreter use follows Python by default.

use std::fmt::Write as _;

use monty::{MontyRepl, MontyRun};
use monty_types::{CompileOptions, ExcType, PRELUDE_MODULES, PrintWriter, ResourceTracker, SANDBOX_MODULE_NAMES};

fn prelude_options() -> CompileOptions {
    CompileOptions {
        prelude: true,
        ..CompileOptions::default()
    }
}

#[test]
fn direct_runs_require_an_import() {
    let mut run = MontyRun::new("json".to_owned(), "test.py", vec![], CompileOptions::default()).unwrap();
    assert_eq!(run.run_no_limits(vec![]).unwrap_err().exc_type(), ExcType::NameError);
}

#[test]
fn vendored_module_loads_only_when_the_name_is_read() {
    let mut repl = MontyRepl::new("test.py", ResourceTracker::default(), prelude_options());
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
fn calling_a_prelude_attribute_imports_it_before_the_type_error() {
    let mut repl = MontyRepl::new("test.py", ResourceTracker::default(), prelude_options());
    let error = repl
        .feed_run("import builtins\nbuiltins.textwrap()", vec![], PrintWriter::Disabled)
        .unwrap_err();
    assert_eq!(error.exc_type(), ExcType::TypeError);
    assert!(repl.is_file_module_cached("textwrap"));
}

#[test]
fn prelude_names_in_dynamic_namespaces() {
    let code = r#"
assert eval("math.sqrt(9)", {}) == 3
exec("assert json.loads('42') == 42", {})
try:
    eval("pathlib", {})
except NameError:
    pass
else:
    raise AssertionError('pathlib is outside the prelude')
"#;
    let mut run = MontyRun::new(code.to_owned(), "test.py", vec![], prelude_options()).unwrap();
    run.run_no_limits(vec![]).unwrap();
}

#[test]
fn prelude_attributes_are_not_submodules() {
    let mut run = MontyRun::new("import builtins.json".to_owned(), "test.py", vec![], prelude_options()).unwrap();
    let error = run.run_no_limits(vec![]).unwrap_err();
    assert_eq!(error.exc_type(), ExcType::ModuleNotFoundError);
    assert_eq!(
        error.message(),
        Some("No module named 'builtins.json'; 'builtins' is not a package")
    );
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
    let mut run = MontyRun::new(code, "test.py", vec![], prelude_options()).unwrap();
    run.run_no_limits(vec![]).unwrap();
}
