//! The input a validator reads: a Python value or a streamed JSON document.
//!
//! The [`Input`] trait is what pydantic-core's `Input` trait is for Monty:
//! each method is one coercion the validators need (`validate_int`, a
//! sequence to iterate, a mapping to walk), implemented once for Python
//! values and once for JSON tokens, so the validators in `validate.rs` are
//! written once. Results carry an [`Exactness`], which smart unions use to
//! rank their candidates.

use monty_pydantic::input;
pub(crate) use monty_pydantic::input::{ArgumentsShape, Exactness, InputKind, Match, SeqKind};
use monty_types::ValidationInputType;

use crate::{
    bytecode::VM,
    heap::{ContainsHeap, DropWithContext, HeapId},
    modules::pydantic::{
        catalogue::ErrorType,
        errors::{ValError, ValResult},
    },
    value::Value,
};

pub(crate) type State = input::State<HeapId>;

/// One value under validation, in either input mode. An input may hold a
/// reference, so one kept past its step is released through `drop_with`.
pub(crate) trait Input: Sized + for<'h> DropWithContext<VM<'h>> {
    /// Items of a sequence input, each an `Input` of the same mode.
    type Seq: Sequence<Self>;
    /// Entries of a mapping input: keys are string values for a JSON object
    /// and any value for a Python dict, so each is an `Input` too.
    type Map: Mapping<Self>;

    const INPUT_TYPE: ValidationInputType;

    /// The input as a Python value, for `Any`, error reports and literal
    /// comparisons. A JSON input is consumed by this.
    fn to_value(&mut self, vm: &mut VM<'_>) -> ValResult<Value>;

    fn is_none(&self) -> bool;

    fn validate_bool(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<bool>>;

    /// An `int` value: `Value::Int` or a big integer.
    fn validate_int(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Value>>;

    fn validate_float(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<f64>>;

    /// A `str` value.
    fn validate_str(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Value>>;

    /// A `bytes` value.
    fn validate_bytes(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Value>>;

    fn validate_datetime(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Value>>;

    fn validate_date(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Value>>;

    fn validate_time(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Value>>;

    fn validate_timedelta(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Value>>;

    fn validate_decimal(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Value>>;

    /// The input as a sequence of `kind`, or the type error for `kind`.
    fn validate_sequence(&mut self, kind: SeqKind, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Self::Seq>>;

    /// The input as a mapping, or `dict_type`.
    fn validate_dict(&mut self, strict: bool, vm: &mut VM<'_>) -> ValResult<Match<Self::Map>>;

    /// The input as the arguments of dataclass `class_name`: a mapping, or
    /// `dataclass_type` naming the class.
    fn validate_dataclass_args(&mut self, class_name: &str, vm: &mut VM<'_>) -> ValResult<Self::Map>;

    /// The input when it is already an instance of the class `class_id`,
    /// which a dataclass validator passes through; never for JSON.
    fn instance_of(&self, class_id: HeapId, vm: &VM<'_>) -> Option<Value>;

    /// Runs `attempt` on this input such that a failure leaves the input
    /// where it was: a JSON input forks its parser and adopts the fork only
    /// on success. Unions try each member through this.
    fn attempt<R>(
        &mut self,
        vm: &mut VM<'_>,
        attempt: impl FnOnce(&mut Self, &mut VM<'_>) -> ValResult<R>,
    ) -> ValResult<R>;

    /// Runs `body` on an input [`Mapping::hold_entry`] kept past its place: a
    /// JSON input reads its token again, then puts the parser back where it was.
    fn replay<R>(
        &mut self,
        vm: &mut VM<'_>,
        body: impl FnOnce(&mut Self, &mut VM<'_>) -> ValResult<R>,
    ) -> ValResult<R> {
        body(self, vm)
    }

    /// A coarse kind for pruning union members before they run.
    fn kind(&self) -> InputKind;

    /// How a namedtuple reads the input as its arguments.
    fn arguments_shape(&self, vm: &VM<'_>) -> ArgumentsShape;

    /// The heap object the input is, for the recursion guard; `None` for JSON
    /// and for immediate values.
    fn heap_id(&self) -> Option<HeapId>;

    /// The key this input is, when a mapping yielded it: the Python value, or
    /// the string a JSON object key was read into; `None` for a JSON token.
    /// Dataclass fields are matched through this without materialising the key.
    fn key_value(&self) -> Option<&Value>;

    /// The error `error_type` on this input, consuming a JSON input.
    fn error<T>(&mut self, error_type: ErrorType, vm: &mut VM<'_>) -> ValResult<T> {
        let value = self.to_value(vm)?;
        Err(ValError::owned(error_type, value))
    }
}

/// The input that several line errors on one value report, materialised on
/// first use and shared after, as pydantic-core's line errors share their input.
/// Without it a JSON input is parsed again for every missing field.
#[derive(Default)]
pub(crate) struct SharedInput(Option<Value>);

impl SharedInput {
    /// A reference to `input` as a value, owned by the caller.
    pub(crate) fn get(&mut self, input: &mut impl Input, vm: &mut VM<'_>) -> ValResult<Value> {
        if self.0.is_none() {
            self.0 = Some(input.to_value(vm)?);
        }
        Ok(self.0.as_ref().expect("set above").clone_with_heap(vm.heap))
    }
}

impl<C: ContainsHeap> DropWithContext<C> for SharedInput {
    fn drop_with(self, ctx: &mut C) {
        self.0.drop_with(ctx);
    }
}

/// The items of a sequence input, in order. A cursor may hold references, so
/// it is released through `drop_with`; callers guard it with `defer_drop_mut!`.
pub(crate) trait Sequence<I: Input>: Sized + for<'h> DropWithContext<VM<'h>> {
    /// The item count when known up front.
    fn len(&self) -> Option<usize>;

    /// The next item, or `None` at the end. Each item must be released with
    /// [`finish_item`](Self::finish_item) once validated.
    fn next(&mut self, vm: &mut VM<'_>) -> ValResult<Option<I>>;

    /// Releases an item: a Python item drops its reference, a JSON item must
    /// have been consumed.
    fn finish_item(&mut self, item: I, vm: &mut VM<'_>);
}

/// The entries of a mapping input, in order; released like a [`Sequence`].
pub(crate) trait Mapping<I: Input>: Sized + for<'h> DropWithContext<VM<'h>> {
    /// The next `(key, value)` entry, or `None` at the end.
    fn next(&mut self, vm: &mut VM<'_>) -> ValResult<Option<(I, I)>>;

    fn finish_entry(&mut self, key: I, value: I, vm: &mut VM<'_>);

    /// Finishes an entry but keeps its value, for a dataclass field met before
    /// the fields declared ahead of it: validated later through [`Input::replay`].
    fn hold_entry(&mut self, key: I, value: I, vm: &mut VM<'_>) -> I;
}
