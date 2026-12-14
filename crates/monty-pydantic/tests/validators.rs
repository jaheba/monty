//! Exercise the extension without linking the interpreter.
use std::rc::Rc;

use monty_pydantic::{
    TypeAdapter,
    arena::{Arena, DataclassValidator, FieldDefault, FieldValidator, Validator},
    catalogue::ErrorType,
    coerce::{Digits, float_as_int, str_as_bool, str_as_int},
    input::{Exactness, InputKind},
};
use monty_types::{ResourceTracker, ValidationInputType};

#[test]
fn recursive_adapter_owns_each_handle_once() {
    let tracker = ResourceTracker::default();
    let mut arena = Arena::default();
    let node = arena.try_push(Validator::Any, &tracker).unwrap();
    let children = arena.try_push(Validator::List(node), &tracker).unwrap();
    arena.fill(
        node,
        Validator::Dataclass(DataclassValidator {
            class: 11,
            name: "Node".into(),
            fields: vec![FieldValidator {
                name: "children",
                validator: children,
                default: FieldDefault::Factory(12),
            }],
            post_init: false,
        }),
    );
    let mut title = String::new();
    arena
        .write_name(children, |part| {
            title.push_str(part);
            Ok(())
        })
        .unwrap();
    assert_eq!(title, "list[Node]");
    assert!(arena.get(children).might_match(InputKind::Array));
    assert!(!arena.get(children).might_match(InputKind::Object));
    let adapter = TypeAdapter::new(arena, children, Rc::new(title), 10);
    let mut copy = adapter.copy_with(&tracker, |value| value + 100).unwrap();
    let mut seen = Vec::new();
    copy.visit_mut(|value| seen.push(*value));
    adapter.visit(|value| seen.push(*value));
    assert_eq!(seen, [110, 111, 112, 10, 11, 12]);
}

#[test]
fn smart_union_prefers_fields_then_exactness() {
    assert!(Exactness::Lax.beats(Some(2), Exactness::Exact, Some(1)));
    assert!(Exactness::Strict.beats(Some(1), Exactness::Lax, Some(1)));
    assert!(!Exactness::Exact.beats(None, Exactness::Exact, None));
}

#[test]
fn scalar_coercion_and_error_messages() {
    assert_eq!(str_as_int("  +01_200.00 "), Ok(Digits::Small(1200)));
    assert_eq!(str_as_bool("YeS"), Ok(true));
    assert_eq!(float_as_int(0.5), Err(ErrorType::IntFromFloat {}));
    let err = ErrorType::StringTooShort { min_length: 2 };
    let message = err
        .render_message(ValidationInputType::Python, |msg, field, value| {
            Ok::<_, ()>(msg.replace(field, value))
        })
        .unwrap();
    assert_eq!(message, "String should have at least 2 characters");
}
