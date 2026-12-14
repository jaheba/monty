//! Exercise the compiled module set in a fresh process with the default runtime.
use monty::{
    MontyRun,
    runtime::{Export, ModuleDef, RuntimeDef},
};
use monty_types::CompileOptions;

#[test]
fn compiled_modules() {
    #[cfg(feature = "pydantic")]
    let code = r"
from pydantic import TypeAdapter, ValidationError
from copy import copy, deepcopy
adapter = TypeAdapter(list[int])
for obj in (adapter, copy(adapter), deepcopy(adapter)):
    assert type(obj) is TypeAdapter
    assert obj.validate_json('[1]') == [1]
    try:
        obj.validate_python(['bad'])
    except ValidationError as error:
        assert error.error_count() == 1
    else:
        assert False
";
    #[cfg(not(feature = "pydantic"))]
    let code = r"
import sys
assert 'pydantic' not in sys.builtin_module_names
try:
    import pydantic
except ModuleNotFoundError:
    pass
else:
    assert False
";
    MontyRun::new(code.to_owned(), "test.py", vec![], CompileOptions::default())
        .unwrap()
        .run_no_limits(vec![])
        .unwrap();
}

#[test]
#[should_panic(expected = "unregistered extension class")]
fn rejects_unknown_class() {
    const BASE: RuntimeDef = RuntimeDef::minimal();
    let bad = ModuleDef::new("bad", &[("Missing", Export::Class("Missing"))]);
    let _ = BASE.with_module(bad);
}
