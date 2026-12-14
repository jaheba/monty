//! Convert live Python error contexts and apply the VM's output limits.
use std::rc::Rc;

pub(crate) use monty_pydantic::catalogue::ErrorType;
use monty_pydantic::catalogue::{ErrorValue, Number, ReadField};
use monty_types::{LARGE_RESULT_THRESHOLD, ResourceTracker, ValidationInputType};
use num_traits::ToPrimitive;

use crate::{
    bytecode::VM,
    exception_private::{ExcType, ExcTypeExt, RunError, RunResult, SimpleException},
    modules::pydantic::snapshot::{snapshot_value, str_string},
    string_builder::StringBuilder,
    value::Value,
};

struct Context<'a, 'h> {
    entries: &'a [(Value, Value)],
    vm: &'a mut VM<'h>,
}

impl<T: CtxField> ReadField<T, RunError> for Context<'_, '_> {
    fn read(&mut self, field: &str, variant: &str) -> RunResult<T> {
        T::from_context(self.entries, field, variant, self.vm)
    }
}

pub(crate) fn from_name(name: &str, entries: &[(Value, Value)], vm: &mut VM<'_>) -> RunResult<ErrorType> {
    ErrorType::from_name(name, &mut Context { entries, vm }, || {
        SimpleException::new_msg(ExcType::KeyError, format!("Invalid error type: '{name}'")).into()
    })
}

pub(crate) fn render_message(
    error: &ErrorType,
    input_type: ValidationInputType,
    tracker: &ResourceTracker,
) -> RunResult<String> {
    error.render_message(input_type, |message, placeholder, text| {
        replace_field(message, placeholder, text, tracker)
    })
}

/// Earlier substitutions can introduce further placeholders, so replacements may amplify.
fn replace_field(message: String, placeholder: &str, text: &str, tracker: &ResourceTracker) -> RunResult<String> {
    let Some((before, after)) = message.split_once(placeholder) else {
        return Ok(message);
    };
    let mut out = StringBuilder::new(tracker);
    out.push_str(before)?;
    for (index, part) in after.split(placeholder).enumerate() {
        tracker.check_time_every(index)?;
        out.push_str_parts([text, part])?;
    }
    out.finish_raw()
}

pub(crate) trait CtxField: Sized {
    /// Reads and converts the entry named `field`, with pydantic's errors for a
    /// missing or mistyped one.
    fn from_context(ctx: &[(Value, Value)], field: &str, variant: &str, vm: &mut VM<'_>) -> RunResult<Self>;
}

/// Reads a required context entry, converting it with `convert`; a missing
/// entry and a failed conversion raise the `TypeError`s pydantic raises.
fn required_context<T>(
    ctx: &[(Value, Value)],
    field: &str,
    variant: &str,
    type_name: &str,
    vm: &VM<'_>,
    convert: impl FnOnce(&Value, &VM<'_>) -> Option<T>,
) -> RunResult<T> {
    convert(find_context(ctx, field, variant, vm)?, vm)
        .ok_or_else(|| ExcType::type_error(format!("{variant}: '{field}' context value must be a {type_name}")))
}

/// The context entry keyed by the string `field`, or pydantic's `TypeError` when it is missing.
fn find_context<'a>(ctx: &'a [(Value, Value)], field: &str, variant: &str, vm: &VM<'_>) -> RunResult<&'a Value> {
    ctx.iter()
        .find(|(key, _)| key.as_str(vm) == Some(field))
        .map(|(_, value)| value)
        .ok_or_else(|| ExcType::type_error(format!("{variant}: '{field}' required in context")))
}

fn unsigned_context(value: &Value, vm: &VM<'_>) -> Option<usize> {
    match value {
        Value::Int(n) => usize::try_from(*n).ok(),
        _ => value.as_long_int(vm)?.to_usize(),
    }
}

impl CtxField for String {
    fn from_context(ctx: &[(Value, Value)], field: &str, variant: &str, vm: &mut VM<'_>) -> RunResult<Self> {
        let text = find_context(ctx, field, variant, vm)?
            .as_str(vm)
            .ok_or_else(|| ExcType::type_error(format!("{variant}: '{field}' context value must be a String")))?;
        if text.len() >= LARGE_RESULT_THRESHOLD {
            vm.heap.tracker().check_allocation(text.len())?;
        }
        Ok(text.to_owned())
    }
}

impl CtxField for Rc<String> {
    fn from_context(ctx: &[(Value, Value)], field: &str, variant: &str, vm: &mut VM<'_>) -> RunResult<Self> {
        String::from_context(ctx, field, variant, vm).map(Self::new)
    }
}

impl CtxField for usize {
    fn from_context(ctx: &[(Value, Value)], field: &str, variant: &str, vm: &mut VM<'_>) -> RunResult<Self> {
        required_context(ctx, field, variant, "usize", vm, unsigned_context)
    }
}

impl CtxField for u64 {
    fn from_context(ctx: &[(Value, Value)], field: &str, variant: &str, vm: &mut VM<'_>) -> RunResult<Self> {
        required_context(ctx, field, variant, "u64", vm, |value, vm| match value {
            Value::Int(n) => Self::try_from(*n).ok(),
            _ => value.as_long_int(vm)?.to_u64(),
        })
    }
}

impl CtxField for i64 {
    fn from_context(ctx: &[(Value, Value)], field: &str, variant: &str, vm: &mut VM<'_>) -> RunResult<Self> {
        required_context(ctx, field, variant, "i32", vm, |value, _| match value {
            Value::Int(n) => Some(*n),
            _ => None,
        })
    }
}

impl CtxField for Option<usize> {
    fn from_context(ctx: &[(Value, Value)], field: &str, variant: &str, vm: &mut VM<'_>) -> RunResult<Self> {
        required_context(ctx, field, variant, "Option<usize>", vm, |value, vm| match value {
            Value::None => Some(None),
            _ => unsigned_context(value, vm).map(Some),
        })
    }
}

impl CtxField for Number {
    fn from_context(ctx: &[(Value, Value)], field: &str, variant: &str, vm: &mut VM<'_>) -> RunResult<Self> {
        let value = find_context(ctx, field, variant, vm)?;
        let not_number = || ExcType::type_error(format!("{variant}: '{field}' context value must be a Number"));
        match value {
            Value::Int(n) => Ok(Self::Int(*n)),
            Value::Float(f) => Ok(Self::Float(*f)),
            Value::Bool(b) => Ok(Self::Int(i64::from(*b))),
            _ if let Some(n) = value.as_long_int(vm) => {
                let float = n.to_f64().filter(|f| f.is_finite()).ok_or_else(not_number)?;
                Ok(Self::WideInt {
                    value: n.clone(),
                    float,
                })
            }
            _ => match value.py_float(vm) {
                Ok(Some(f)) => Ok(Self::Float(f)),
                Ok(None) | Err(RunError::Exc(_)) => {
                    let text = value.as_str(vm).ok_or_else(not_number)?;
                    if text.len() >= LARGE_RESULT_THRESHOLD {
                        vm.heap.tracker().check_allocation(text.len())?;
                    }
                    Ok(Self::Text(text.to_owned()))
                }
                Err(err) => Err(err),
            },
        }
    }
}

impl CtxField for ErrorValue {
    fn from_context(ctx: &[(Value, Value)], field: &str, variant: &str, vm: &mut VM<'_>) -> RunResult<Self> {
        let value = find_context(ctx, field, variant, vm)?;
        Ok(Self {
            text: str_string(value, vm)?,
            object: snapshot_value(value, vm)?,
        })
    }
}
