#![cfg(feature = "pydantic")]

use std::thread;

use insta::assert_snapshot;
use monty::MontyRun;
use monty_types::{CompileOptions, ExcType, MontyException, MontyObject, PrintWriter, ResourceLimits, ResourceTracker};

#[cfg(target_pointer_width = "64")]
#[test]
fn json_indent_accepts_unsigned_long_ints() {
    let code = "\
from pydantic import TypeAdapter
adapter = TypeAdapter(int)
(adapter.dump_json(42, indent=9223372036854775808), adapter.dump_json(42, indent=2**63))
";
    let result = run(code).unwrap();
    assert_eq!(result, MontyObject::tuple(vec![MontyObject::bytes(b"42".to_vec()); 2]));
}

#[cfg(target_pointer_width = "64")]
#[test]
fn unsigned_error_context_keeps_its_full_value() {
    let code = "\
from pydantic import ValidationError
values = []
for n in [9223372036854775808, 2**63]:
    exc = ValidationError.from_exception_data('T', [
        {'type': 'too_short', 'ctx': {'field_type': 'List', 'min_length': n, 'actual_length': 1}},
    ])
    values.append(exc.errors()[0]['ctx']['min_length'] == n)
values
";
    assert_eq!(run(code).unwrap(), MontyObject::list(vec![MontyObject::bool(true); 2]));
}

#[test]
fn json_integer_width_limit() {
    let code = "from pydantic import TypeAdapter\nTypeAdapter(int).dump_json(1 << (128 * 1024))";
    let error = run(code).unwrap_err();
    assert_eq!(error.exc_type(), ExcType::PydanticSerializationError);
    assert_snapshot!(error.message().unwrap(), @"Error serializing to JSON: integer exceeds 131072-bit limit");
}

#[test]
fn pydantic_native_walks_are_bounded() {
    let code = "\
from dataclasses import dataclass
from pydantic import TypeAdapter, ValidationError

hint = int
for _ in range(1000):
    hint = list[hint]
try:
    TypeAdapter(hint)
    assert False, 'expected schema depth limit'
except RecursionError:
    pass

@dataclass
class Node:
    child: 'Node | None'

adapter = TypeAdapter(Node)
value = None
for _ in range(1000):
    value = {'child': value}
try:
    adapter.validate_python(value)
    assert False, 'expected validation depth limit'
except RecursionError:
    pass

value = 1
for _ in range(2000):
    value = [value]
try:
    TypeAdapter(int).validate_python(value)
    assert False, 'expected ValidationError'
except ValidationError as exc:
    snapshot = exc.errors()[0]['input']
    assert isinstance(snapshot, list), 'the snapshot should keep the outer containers'
    while isinstance(snapshot, list):
        snapshot = snapshot[0]
    assert snapshot == '...'
TypeAdapter(int).validate_python('42')
";
    let value = thread::Builder::new()
        // WebAssembly workers have a 1 MiB stack.
        .stack_size(1024 * 1024)
        .spawn(move || {
            let mut runner = MontyRun::new(code.to_owned(), "test.py", vec![], CompileOptions::default()).unwrap();
            let tracker = ResourceTracker::new(ResourceLimits::default().max_recursion_depth(4_000));
            runner.run(vec![], tracker, PrintWriter::Disabled).unwrap()
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(value, MontyObject::int(42));
}

fn run(code: &str) -> Result<MontyObject, MontyException> {
    MontyRun::new(code.to_owned(), "test.py", vec![], CompileOptions::default())
        .unwrap()
        .run(vec![], ResourceTracker::default(), PrintWriter::Disabled)
}

/// The adapter owns the dataclass through both its hint and its validator.
/// A missing edge leaves the cycle alive and an extra edge can free a live class.
#[cfg(feature = "test-hooks")]
#[test]
fn adapter_class_cycle_is_collected() {
    let code = r"
import gc
from dataclasses import dataclass
from pydantic import TypeAdapter

@dataclass
class Row:
    n: int

Row.adapter = TypeAdapter(Row)
gc.collect()
assert Row.adapter.validate_python({'n': '42'}).n == 42
gc.collect()
del Row
gc.collect()
";
    let tracker = ResourceTracker::new(ResourceLimits::default().gc_interval(100_000));
    let freed = MontyRun::new(code.to_owned(), "test.py", vec![], CompileOptions::default())
        .unwrap()
        .run(vec![], tracker, PrintWriter::Disabled)
        .unwrap();
    assert!(
        freed.as_ref().as_int().unwrap() >= 2,
        "expected the adapter and class to be collected"
    );
}

/// Re-raising must preserve the data the Rust API exposes and the exception
/// semantics Python observed while the exception was still in the VM.
#[test]
fn extension_exceptions_retain_their_payloads() {
    let validation = run(r"
from pydantic import TypeAdapter, ValidationError
try:
    TypeAdapter(list[int]).validate_python(['bad'])
except ValueError as exc:
    assert type(exc) is ValidationError
    assert exc.args == ()
    assert repr(exc) == str(exc)
    assert exc.error_count() == 1
    assert exc.errors()[0]['loc'] == (0,)
    raise
")
    .unwrap_err();
    assert_eq!(validation.exc_type(), ExcType::ValidationError);
    let data = validation.data().validation().unwrap();
    assert_eq!(data.title, "list[int]");
    assert_eq!(data.line_errors[0].error_type, "int_parsing");
    assert_eq!(data.line_errors[0].input, MontyObject::string("bad"));

    let user = run(r#"
from pydantic import PydanticUserError, PydanticSchemaGenerationError
assert issubclass(PydanticUserError, RuntimeError)
try:
    raise PydanticSchemaGenerationError('bad hint')
except PydanticUserError as exc:
    assert exc.args == ('bad hint',)
    assert exc.message == 'bad hint'
    assert repr(exc) == "PydanticSchemaGenerationError('bad hint')"
    raise
"#)
    .unwrap_err();
    assert_eq!(user.exc_type(), ExcType::PydanticSchemaGenerationError);
    let data = user.data().pydantic_user().unwrap();
    assert_eq!(data.message, "bad hint");
    assert_eq!(data.code.as_deref(), Some("schema-for-unknown-type"));
}
