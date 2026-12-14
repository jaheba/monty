//! Interpreter bindings for Pydantic's validator graph.
use monty_pydantic::arena;
pub(crate) use monty_pydantic::arena::ValidatorId;
use monty_types::ResourceTracker;

use crate::{
    bytecode::VM,
    exception_private::RunResult,
    heap::{ContainsHeap, DropWithContext},
    intern::StringId,
    string_builder::StringBuilder,
    value::Value,
};

pub(crate) type Arena = arena::Arena<Value, StringId>;
pub(crate) type Validator = arena::Validator<Value, StringId>;
pub(crate) type DataclassValidator = arena::DataclassValidator<Value, StringId>;
pub(crate) type FieldValidator = arena::FieldValidator<Value, StringId>;
pub(crate) type LiteralValidator = arena::LiteralValidator<Value>;
pub(crate) type NamedTupleValidator = arena::NamedTupleValidator<Value>;
pub(crate) type FieldDefault = arena::FieldDefault<Value>;

pub(crate) trait ArenaExt {
    fn push(&mut self, validator: Validator, vm: &mut VM<'_>) -> RunResult<ValidatorId>;
    fn name(&self, id: ValidatorId, tracker: &ResourceTracker) -> RunResult<String>;
}

impl ArenaExt for Arena {
    fn push(&mut self, validator: Validator, vm: &mut VM<'_>) -> RunResult<ValidatorId> {
        self.try_push(validator, vm.heap.tracker()).map_err(|(err, rejected)| {
            rejected.drop_with(vm);
            err.into()
        })
    }

    fn name(&self, id: ValidatorId, tracker: &ResourceTracker) -> RunResult<String> {
        let mut out = StringBuilder::new(tracker);
        self.write_name(id, |part| out.push_str(part))?;
        out.finish_raw()
    }
}

/// Releases a validator abandoned before it reached the heap; one stored in a
/// `TypeAdapter` is freed through the adapter’s heap traversal.
impl<C: ContainsHeap> DropWithContext<C> for Validator {
    fn drop_with(self, ctx: &mut C) {
        match self {
            Self::Literal(literal) => literal.choices.drop_with(ctx),
            Self::Dataclass(dataclass) => {
                dataclass.class.drop_with(ctx);
                dataclass.fields.drop_with(ctx);
            }
            Self::NamedTuple(named_tuple) => named_tuple.class.drop_with(ctx),
            _ => {}
        }
    }
}

impl<C: ContainsHeap> DropWithContext<C> for FieldDefault {
    fn drop_with(self, ctx: &mut C) {
        if let Self::Value(value) | Self::Factory(value) = self {
            value.drop_with(ctx);
        }
    }
}

impl<C: ContainsHeap> DropWithContext<C> for FieldValidator {
    fn drop_with(self, ctx: &mut C) {
        self.default.drop_with(ctx);
    }
}

impl<C: ContainsHeap> DropWithContext<C> for Arena {
    fn drop_with(self, ctx: &mut C) {
        self.into_validators().drop_with(ctx);
    }
}
