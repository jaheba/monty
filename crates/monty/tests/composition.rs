//! A separate test executable owns this worker definition.
#![cfg(feature = "pydantic")]
use monty::{
    Dump, MontyRepl, MontyRun, Session, SessionRef, dump,
    runtime::{Export, ModuleDef, PYDANTIC, RuntimeDef},
};
use monty_types::{
    BuiltinsFunctions, CallArgs, CompileOptions, ExcType, MontyException, MontyObject, PrintWriter, ResourceTracker,
};

fn twice(args: &CallArgs) -> Result<MontyObject, MontyException> {
    let mut values = args.args();
    if values.len() == 1
        && args.kwargs().len() == 0
        && let Some(n) = values.next().and_then(|v| v.as_int()).and_then(|n| n.checked_mul(2))
    {
        return Ok(MontyObject::int(n));
    }
    Err(MontyException::new(
        ExcType::ValueError,
        Some("expected a small integer".into()),
    ))
}

const CUSTOM: ModuleDef = ModuleDef::new("custom", &[("twice", Export::Function(twice))]);
const RANDOM: ModuleDef = ModuleDef::new("random", &[("seed", Export::Function(twice))]);
const RUNTIME: RuntimeDef = RuntimeDef::minimal()
    .with_standard_module("builtins")
    .with_standard_module("random")
    .with_standard_module("sys")
    .with_module(PYDANTIC)
    .with_module(CUSTOM)
    .replace_module(RANDOM)
    .without_builtin(BuiltinsFunctions::Eval)
    .without_builtin(BuiltinsFunctions::Exec);

#[test]
fn composed_worker() {
    RUNTIME.install("test-v1");
    let mut repl = MontyRepl::new("test.py", ResourceTracker::default(), CompileOptions::default());
    repl.feed_run(
        r"
import custom, random, sys, builtins
from custom import twice
from pydantic import TypeAdapter, ValidationError, VERSION, __version__
assert VERSION is __version__
adapter = TypeAdapter(int)
assert adapter.validate_python('42') == 42
try:
    adapter.validate_python('bad')
except ValidationError:
    pass
else:
    assert False
assert twice is custom.twice
assert twice(7) == 14
assert random.seed(9) == 18
assert not hasattr(random, 'Random')
assert 'custom' in sys.builtin_module_names
assert 'pydantic' in sys.builtin_module_names
assert 'math' not in sys.builtin_module_names
assert not hasattr(builtins, 'eval')
assert not hasattr(builtins, 'exec')
try:
    twice(bad=1)
except ValueError:
    pass
else:
    assert False
",
        vec![],
        PrintWriter::Disabled,
    )
    .unwrap();
    for (code, expected) in [
        ("import math", ExcType::ModuleNotFoundError),
        ("import colorsys", ExcType::ModuleNotFoundError),
        ("eval('1')", ExcType::NameError),
        ("alias = exec", ExcType::NameError),
        ("from builtins import eval", ExcType::ImportError),
    ] {
        assert_eq!(
            repl.feed_run(code, vec![], PrintWriter::Disabled)
                .unwrap_err()
                .exc_type(),
            expected,
            "{code}"
        );
    }
    let bytes = dump("test.py", None, &[], SessionRef::Idle(&repl)).unwrap();
    assert!(Dump::load(&bytes[b"MONTY-EXT\0test-v1\0".len()..]).is_err());
    let Session::Idle(mut restored) = Dump::load(&bytes).unwrap().state else {
        panic!("expected idle")
    };
    restored
        .feed_run(
            "assert twice(adapter.validate_python('9')) == 18",
            vec![],
            PrintWriter::Disabled,
        )
        .unwrap();

    let mut run = MontyRun::new(
        "alias('42')".into(),
        "test.py",
        vec!["alias".into()],
        CompileOptions::default(),
    )
    .unwrap();
    let err = run
        .run_no_limits(vec![MontyObject::builtin_function(BuiltinsFunctions::Eval)])
        .unwrap_err();
    assert_eq!(err.exc_type(), ExcType::NameError);
}
