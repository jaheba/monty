//! `pydantic_core.ValidationError`: collecting line errors during validation,
//! raising the exception, and the methods sandboxed code reads it through;
//! plus the `PydanticUserError` constructors.
//!
//! Validators accumulate [`LineError`]s holding live input values; building the exception
//! snapshots each input (see `snapshot.rs`) and renders the messages, so the
//! exception itself is plain data. `str(exc)` is rendered once at that point
//! and stored as the exception's message; `errors()`, `error_count()`, `json()`
//! and `title` read the stored [`ValidationErrorData`], shared behind an `Arc`
//! so raising and reading never copy the snapshots.

use std::sync::Arc;

use jiter::JiterError;
use monty_pydantic::errors::{self, PendingLoc};
pub(crate) use monty_pydantic::errors::{ERROR_URL_PREFIX, SCHEMA_GENERATION_CODE};
use monty_types::{
    ExcData, LARGE_RESULT_THRESHOLD, LocItem, MontyObject, PydanticUserErrorData, ResourceError, ResourceTracker,
    ValidationErrorData, ValidationInputType, ValidationLineError,
};
use num_bigint::Sign;
use num_traits::ToPrimitive;
use smallvec::SmallVec;

use crate::{
    args::{ArgValues, FromArgs},
    bytecode::{CallResult, VM},
    defer_drop,
    exception_private::{ExcType, ExcTypeExt, ExceptionValue, RunError, RunResult, SimpleException},
    heap::{ContainsHeap, DropGuard, DropWithContext, HeapData, HeapObjectRead},
    intern::StaticStrings,
    modules::pydantic::{
        catalogue::{self, ErrorType},
        json_writer::{InfNan, JsonWriter},
        snapshot::{Snapshotter, restore_value, str_string, try_repr_string, type_name},
    },
    py_attrs::PyAttrs,
    string_builder::StringBuilder,
    types::{Dict, List, Tuple, TypeRef, str::PyStr},
    value::Value,
};

pub(crate) type LineError = errors::LineError<Value>;

/// Why a validator failed: one or more line errors, an interpreter error (a
/// resource limit, a recursion limit) that aborts validation outright, or
/// malformed JSON, which `validate_json` reports as `json_invalid` on the
/// whole document in place of any line errors.
#[derive(Debug)]
pub(crate) enum ValError {
    Lines(Vec<LineError>),
    Run(RunError),
    Json(JiterError),
}

impl ValError {
    /// A single root-located line error taking ownership of `input`.
    pub(crate) fn owned(error_type: ErrorType, input: Value) -> Self {
        Self::Lines(vec![LineError::owned(error_type, input)])
    }
}

impl From<RunError> for ValError {
    fn from(err: RunError) -> Self {
        Self::Run(err)
    }
}

impl From<ResourceError> for ValError {
    fn from(err: ResourceError) -> Self {
        Self::Run(err.into())
    }
}

impl<C: ContainsHeap> DropWithContext<C> for ValError {
    fn drop_with(self, ctx: &mut C) {
        if let Self::Lines(lines) = self {
            lines.drop_with(ctx);
        }
    }
}

pub(crate) type ValResult<T> = Result<T, ValError>;

/// Turns a validator failure into the exception to raise: a `ValidationError`
/// titled `title` for line errors, or the interpreter error itself.
pub(crate) fn into_run_error(
    error: ValError,
    title: &str,
    input_type: ValidationInputType,
    vm: &mut VM<'_>,
) -> RunError {
    match error {
        ValError::Lines(lines) => build(title, input_type, lines, false, vm).map_or_else(|err| err, RunError::from),
        ValError::Run(err) => err,
        ValError::Json(_) => unreachable!("validate_json reports malformed JSON before raising"),
    }
}

/// The `ValidationError` for malformed JSON: one `json_invalid` line error on
/// the whole document, as pydantic raises before any validation.
pub(crate) fn json_invalid_error(title: &str, description: String, document: Value, vm: &mut VM<'_>) -> RunError {
    let line = LineError::owned(ErrorType::JsonInvalid { error: description }, document);
    build(title, ValidationInputType::Json, vec![line], false, vm).map_or_else(|err| err, RunError::from)
}

impl<C: ContainsHeap> DropWithContext<C> for LineError {
    fn drop_with(self, ctx: &mut C) {
        self.input.drop_with(ctx);
    }
}

/// Builds the `ValidationError` for `lines`, snapshotting each input under one
/// shared budget and preflighting the copies of messages and locations.
fn build(
    title: &str,
    input_type: ValidationInputType,
    lines: Vec<LineError>,
    hide_input: bool,
    vm: &mut VM<'_>,
) -> RunResult<SimpleException> {
    defer_drop!(lines, vm);
    let mut snapshotter = Snapshotter::new();
    vm.heap
        .tracker()
        .check_allocation(lines.len().saturating_mul(size_of::<ValidationLineError>()))?;
    let mut line_errors = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        vm.heap.tracker().check_memory_time_every(index)?;
        line.check_materialization(vm.heap.tracker())?;
        let error_type = &line.error_type;
        line_errors.push(ValidationLineError {
            msg: catalogue::render_message(error_type, input_type, vm.heap.tracker())?,
            ctx: error_type
                .context()
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
            error_type: error_type.type_str().to_owned(),
            loc: line.loc.iter().rev().map(PendingLoc::materialize).collect(),
            input_type_name: type_name(&line.input, vm),
            input: snapshotter.snapshot(&line.input, vm)?,
        });
    }
    if title.len() >= LARGE_RESULT_THRESHOLD {
        vm.heap.tracker().check_allocation(title.len())?;
    }
    let data = ValidationErrorData {
        title: title.to_owned(),
        input_type,
        line_errors,
    };
    let message = display(&data, hide_input, vm.heap.tracker())?;
    Ok(SimpleException::new_msg(ExcType::ValidationError, message).with_data(ExcData::Validation(Arc::new(data))))
}

/// The VM's writer retains any allocation error until `finish_raw`.
fn display(data: &ValidationErrorData, hide_input: bool, tracker: &ResourceTracker) -> RunResult<String> {
    let mut out = StringBuilder::new(tracker);
    errors::write_display(data, hide_input, tracker, &mut out)?;
    out.finish_raw()
}

/// The `title` attribute of a `ValidationError`; `None` for any other name.
pub(crate) fn getattr<'h>(data: &ValidationErrorData, attr: &PyStr<'h>, vm: &VM<'h>) -> Option<Value> {
    match attr.static_string(vm) {
        Some(StaticStrings::Title) => Some(Value::from_str(data.title.clone(), vm.heap)),
        _ => None,
    }
}

/// Arguments of `ValidationError.errors(*, include_url=True, include_context=True, include_input=True)`.
#[derive(FromArgs)]
#[from_args(name = "ValidationError.errors", style = def)]
#[expect(clippy::struct_field_names, reason = "the fields are pydantic's keyword names")]
struct ErrorsArgs {
    #[from_args(kw_only, default = Value::Bool(true))]
    include_url: Value,
    #[from_args(kw_only, default = Value::Bool(true))]
    include_context: Value,
    #[from_args(kw_only, default = Value::Bool(true))]
    include_input: Value,
}

/// Arguments of `ValidationError.json(*, indent=None, include_url=True, include_context=True, include_input=True)`.
#[derive(FromArgs)]
#[from_args(name = "ValidationError.json", style = def)]
struct JsonArgs {
    #[from_args(kw_only, default = Value::None)]
    indent: Value,
    #[from_args(kw_only, default = Value::Bool(true))]
    include_url: Value,
    #[from_args(kw_only, default = Value::Bool(true))]
    include_context: Value,
    #[from_args(kw_only, default = Value::Bool(true))]
    include_input: Value,
}

/// Which optional entries `errors()` and `json()` include.
struct Includes {
    url: bool,
    context: bool,
    input: bool,
}

/// Dispatches a method call on a `ValidationError` instance.
pub(crate) fn call_method<'h>(
    data: &ValidationErrorData,
    attr: &PyStr<'h>,
    args: ArgValues,
    vm: &mut VM<'h>,
) -> RunResult<CallResult> {
    match attr.static_string(vm) {
        Some(StaticStrings::Errors) => {
            let ErrorsArgs {
                include_url,
                include_context,
                include_input,
            } = ErrorsArgs::from_args(args, vm)?;
            let includes = includes(include_url, include_context, include_input, vm)?;
            errors_list(data, &includes, vm).map(CallResult::Value)
        }
        Some(StaticStrings::ErrorCount) => {
            args.check_zero_args("ValidationError.error_count", vm.heap)?;
            let count = i64::try_from(data.line_errors.len()).unwrap_or(i64::MAX);
            Ok(CallResult::Value(Value::Int(count)))
        }
        Some(StaticStrings::Json) => {
            let JsonArgs {
                indent,
                include_url,
                include_context,
                include_input,
            } = JsonArgs::from_args(args, vm)?;
            let indent = {
                defer_drop!(indent, vm);
                json_indent(indent, vm)
            };
            let includes = includes(include_url, include_context, include_input, vm);
            errors_json(data, indent?, &includes?, vm).map(CallResult::Value)
        }
        _ => {
            let type_name: &'static str = ExcType::ValidationError.into();
            Err(ExcType::attribute_error_method(type_name, attr, args, vm))
        }
    }
}

/// An `indent=` argument as PyO3 extracts a `usize`: `None`, a bool or a non-negative int.
pub(crate) fn json_indent(indent: &Value, vm: &VM<'_>) -> RunResult<Option<usize>> {
    let overflow = |negative| {
        if negative {
            overflow_error_negative_unsigned()
        } else {
            ExcType::overflow_error("int too big to convert")
        }
    };
    match indent {
        Value::None => Ok(None),
        Value::Bool(b) => Ok(Some(usize::from(*b))),
        Value::Int(n) => usize::try_from(*n).map(Some).map_err(|_| overflow(*n < 0)),
        other => match other.as_long_int(vm) {
            Some(n) => n.to_usize().map(Some).ok_or_else(|| overflow(n.sign() == Sign::Minus)),
            None => Err(ExcType::type_error_not_integer(&other.py_type_name(vm))),
        },
    }
}

/// Checks the three `include_*` flags are bools, as PyO3 does, releasing them.
fn includes(url: Value, context: Value, input: Value, vm: &mut VM<'_>) -> RunResult<Includes> {
    defer_drop!(url, vm);
    defer_drop!(context, vm);
    defer_drop!(input, vm);
    Ok(Includes {
        url: bool_arg(url, vm)?,
        context: bool_arg(context, vm)?,
        input: bool_arg(input, vm)?,
    })
}

/// A `bool` argument as PyO3 extracts one: no truthiness, only `True` or `False`.
pub(crate) fn bool_arg(value: &Value, vm: &VM<'_>) -> RunResult<bool> {
    match value {
        Value::Bool(flag) => Ok(*flag),
        other => Err(type_error_not_instance(&other.py_type_name(vm), "bool")),
    }
}

/// `errors()`: one dict per line error with `type`, `loc`, `msg` and the
/// optional `input`, `ctx` and `url` entries.
fn errors_list(data: &ValidationErrorData, includes: &Includes, vm: &mut VM<'_>) -> RunResult<Value> {
    vm.heap
        .tracker()
        .check_allocation(data.line_errors.len().saturating_mul(size_of::<Value>()))?;
    let mut guard = DropGuard::new(Vec::with_capacity(data.line_errors.len()), vm);
    let (items, vm) = guard.as_parts_mut();
    for (index, line) in data.line_errors.iter().enumerate() {
        vm.heap.tracker().check_memory_time_every(index)?;
        items.push(line_dict(line, includes, vm)?);
    }
    let (items, vm) = guard.into_parts();
    Ok(Value::Ref(vm.heap.allocate(HeapData::List(List::new(items)))))
}

/// The `errors()` dict for one line error.
fn line_dict(line: &ValidationLineError, includes: &Includes, vm: &mut VM<'_>) -> RunResult<Value> {
    let key = |ss: StaticStrings, vm: &VM<'_>| Value::InternString(vm.interns.intern_static(ss));
    let loc: SmallVec<[Value; 2]> = line
        .loc
        .iter()
        .map(|item| match item {
            LocItem::Key(key) => Value::from_str(key.clone(), vm.heap),
            LocItem::Index(index) => Value::Int(*index),
        })
        .collect();
    let pairs = vec![
        (
            key(StaticStrings::TypeKey, vm),
            Value::from_str(line.error_type.clone(), vm.heap),
        ),
        (key(StaticStrings::Loc, vm), Tuple::allocate(loc, vm.heap)),
        (key(StaticStrings::Msg, vm), Value::from_str(line.msg.clone(), vm.heap)),
    ];
    let mut guard = DropGuard::new(pairs, vm);
    let (pairs, vm) = guard.as_parts_mut();
    if includes.input {
        let input = restore_value(&line.input, vm)?;
        pairs.push((key(StaticStrings::Input, vm), input));
    }
    if includes.context && !line.ctx.is_empty() {
        let ctx = ctx_dict(&line.ctx, vm)?;
        pairs.push((key(StaticStrings::Ctx, vm), ctx));
    }
    if includes.url {
        pairs.push((
            key(StaticStrings::Url, vm),
            Value::from_str(format!("{ERROR_URL_PREFIX}{}", line.error_type), vm.heap),
        ));
    }
    let (pairs, vm) = guard.into_parts();
    let dict = Dict::from_pairs(pairs, vm)?;
    Ok(Value::Ref(vm.heap.allocate(HeapData::Dict(dict))))
}

/// The `ctx` dict of one line error, each value restored from its snapshot.
fn ctx_dict(ctx: &[(String, MontyObject)], vm: &mut VM<'_>) -> RunResult<Value> {
    let mut guard = DropGuard::new(Vec::with_capacity(ctx.len()), vm);
    let (pairs, vm) = guard.as_parts_mut();
    for (name, value) in ctx {
        let value = restore_value(value, vm)?;
        pairs.push((Value::from_str(name.clone(), vm.heap), value));
    }
    let (pairs, vm) = guard.into_parts();
    let dict = Dict::from_pairs(pairs, vm)?;
    Ok(Value::Ref(vm.heap.allocate(HeapData::Dict(dict))))
}

/// `json()`: the `errors()` list as a JSON document.
fn errors_json(
    data: &ValidationErrorData,
    indent: Option<usize>,
    includes: &Includes,
    vm: &mut VM<'_>,
) -> RunResult<Value> {
    let mut writer = JsonWriter::new(indent, InfNan::Constants, vm.heap.tracker());
    writer.begin_array()?;
    for (index, line) in data.line_errors.iter().enumerate() {
        vm.heap.tracker().check_memory_time_every(index)?;
        writer.element()?;
        writer.begin_object()?;
        writer.key("type")?;
        writer.string(&line.error_type)?;
        writer.key("loc")?;
        writer.begin_array()?;
        for item in &line.loc {
            writer.element()?;
            match item {
                LocItem::Key(key) => writer.string(key)?,
                LocItem::Index(index) => writer.int(*index)?,
            }
        }
        writer.end_array()?;
        writer.key("msg")?;
        writer.string(&line.msg)?;
        if includes.input {
            writer.key("input")?;
            writer.object(&line.input)?;
        }
        if includes.context && !line.ctx.is_empty() {
            writer.key("ctx")?;
            writer.begin_object()?;
            for (name, value) in &line.ctx {
                writer.key(name)?;
                writer.object(value)?;
            }
            writer.end_object()?;
        }
        if includes.url {
            writer.key("url")?;
            writer.string(&format!("{ERROR_URL_PREFIX}{}", line.error_type))?;
        }
        writer.end_object()?;
    }
    writer.end_array()?;
    let text = writer.finish()?;
    Ok(Value::from_str(text, vm.heap))
}

/// Arguments of `ValidationError.from_exception_data(title, line_errors, input_type='python', hide_input=False)`.
#[derive(FromArgs)]
#[from_args(name = "ValidationError.from_exception_data", style = def)]
struct FromExceptionDataArgs {
    title: Value,
    line_errors: Value,
    #[from_args(default)]
    input_type: Option<Value>,
    #[from_args(default)]
    hide_input: Option<Value>,
}

/// The class method table for `ValidationError.from_exception_data`.
pub(crate) struct ValidationMethods;

#[monty_macros::pyattrs]
impl<'h> PyAttrs<'h> for ValidationMethods {
    type Receiver = HeapObjectRead<'h, ExceptionValue>;

    #[pyclassmethod(FromExceptionData)]
    fn from_data(_: StaticStrings, _: TypeRef, args: ArgValues, vm: &mut VM<'_>) -> RunResult<CallResult> {
        from_exception_data(args, vm)
    }
}

/// `ValidationError.from_exception_data()`: builds an instance from `errors()`-style dicts.
///
/// Checks run in pydantic's order: the typed arguments, then the entries, then
/// the `input_type` value. pydantic panics on a non-`str` title, where this
/// raises a `TypeError` once the other arguments pass.
fn from_exception_data(args: ArgValues, vm: &mut VM<'_>) -> RunResult<CallResult> {
    let FromExceptionDataArgs {
        title,
        line_errors,
        input_type,
        hide_input,
    } = FromExceptionDataArgs::from_args(args, vm)?;
    defer_drop!(title, vm);
    defer_drop!(line_errors, vm);
    defer_drop!(input_type, vm);
    defer_drop!(hide_input, vm);
    let entries =
        list_items(line_errors, vm).ok_or_else(|| type_error_not_instance(&line_errors.py_type_name(vm), "list"))?;
    defer_drop!(entries, vm);
    let mode = match input_type {
        None => None,
        Some(value) => Some(
            value
                .as_str(vm)
                .map(str::to_owned)
                .ok_or_else(|| type_error_not_instance(&value.py_type_name(vm), "str"))?,
        ),
    };
    let hide_input = match hide_input {
        None => false,
        Some(value) => bool_arg(value, vm)?,
    };
    let title = title
        .as_str(vm)
        .map(str::to_owned)
        .ok_or_else(|| type_error_arg_not_instance("title", &title.py_type_name(vm), "str"))?;
    let mut lines = DropGuard::new(Vec::with_capacity(entries.len()), vm);
    let (lines_mut, vm) = lines.as_parts_mut();
    let mut loc_text_since_check = 0;
    for (index, entry) in entries.iter().enumerate() {
        vm.heap.tracker().check_memory_time_every(index)?;
        lines_mut.push(line_from_dict(entry, &mut loc_text_since_check, vm)?);
    }
    let input_type = match mode.as_deref() {
        None | Some("python") => ValidationInputType::Python,
        Some("json") => ValidationInputType::Json,
        Some(other) => return Err(ExcType::value_error(format!("Invalid error mode: {other}"))),
    };
    let (lines, vm) = lines.into_parts();
    let exc = build(&title, input_type, lines, hide_input, vm)?;
    Ok(CallResult::Value(Value::Ref(
        vm.heap.allocate(HeapData::Exception(exc.into())),
    )))
}

/// Owned copies of a list's items; `None` for anything else, a tuple included.
fn list_items(value: &Value, vm: &VM<'_>) -> Option<Vec<Value>> {
    let Value::Ref(id) = value else { return None };
    match vm.heap.get(*id) {
        HeapData::List(list) => Some(list.items().cloned(vm.heap).collect()),
        _ => None,
    }
}

/// One `from_exception_data` entry: a dict with `type`, `loc`, `input` and an optional `ctx`.
fn line_from_dict(entry: &Value, loc_text_since_check: &mut usize, vm: &mut VM<'_>) -> RunResult<LineError> {
    if !matches!(entry, Value::Ref(id) if matches!(vm.heap.get(*id), HeapData::Dict(_))) {
        return Err(type_error_not_instance(&entry.py_type_name(vm), "dict"));
    }
    let get = |name: &str, vm: &VM<'_>| {
        dict_of(entry, vm)
            .get_by_str(name, vm.heap, vm.interns)
            .map(|value| value.clone_with_heap(vm.heap))
    };
    let type_value = get("type", vm).ok_or_else(|| SimpleException::new_msg(ExcType::KeyError, "type"))?;
    defer_drop!(type_value, vm);
    let type_name = type_value
        .as_str(vm)
        .map(str::to_owned)
        .ok_or_else(|| ExcType::type_error("`type` should be a `str` or `PydanticCustomError`"))?;
    let ctx = get("ctx", vm);
    defer_drop!(ctx, vm);
    let ctx_pairs = match ctx {
        None => Vec::new(),
        Some(ctx) => dict_pairs(ctx, vm).ok_or_else(|| type_error_not_instance(&ctx.py_type_name(vm), "dict"))?,
    };
    defer_drop!(ctx_pairs, vm);
    let error_type = catalogue::from_name(&type_name, ctx_pairs, vm)?;
    let loc = match get("loc", vm) {
        None => Vec::new(),
        Some(loc) => {
            defer_drop!(loc, vm);
            loc_items(loc, loc_text_since_check, vm)?
        }
    };
    Ok(LineError {
        error_type,
        loc,
        input: get("input", vm).unwrap_or(Value::None),
    })
}

/// A `loc` list or tuple as innermost-first steps, batching text checks across lines.
fn loc_items(loc: &Value, text_since_check: &mut usize, vm: &mut VM<'_>) -> RunResult<Vec<PendingLoc>> {
    let items = snapshot_loc_items(loc, vm)?;
    defer_drop!(items, vm);
    let mut steps = Vec::with_capacity(items.len());
    for item in items.iter().rev() {
        let step = loc_item(item, vm)?;
        if let LocItem::Key(key) = &step {
            *text_since_check = text_since_check.saturating_add(key.len());
            if *text_since_check >= LARGE_RESULT_THRESHOLD {
                vm.heap.tracker().check_memory_time()?;
                *text_since_check = 0;
            }
        }
        steps.push(PendingLoc::Item(step));
    }
    Ok(steps)
}

/// One location step as pydantic keeps it: a string, an int (a bool as `0` /
/// `1`), or the repr of anything else.
fn loc_item(item: &Value, vm: &mut VM<'_>) -> RunResult<LocItem> {
    Ok(match item {
        Value::Int(index) => LocItem::Index(*index),
        Value::Bool(b) => LocItem::Index(i64::from(*b)),
        other => match other.as_str(vm) {
            Some(key) => {
                if key.len() >= LARGE_RESULT_THRESHOLD {
                    vm.heap.tracker().check_allocation(key.len())?;
                }
                LocItem::Key(key.to_owned())
            }
            None => LocItem::Key(try_repr_string(other, vm)?),
        },
    })
}

/// Holds the input steps while `repr()` can run Python to convert them.
fn snapshot_loc_items(value: &Value, vm: &VM<'_>) -> RunResult<Vec<Value>> {
    let invalid_loc = || ExcType::type_error("Location must be a list or tuple of strings and ints");
    let Value::Ref(id) = value else {
        return Err(invalid_loc());
    };
    let preflight = |len: usize| {
        vm.heap
            .tracker()
            .check_allocation(len.saturating_mul(size_of::<Value>() + size_of::<PendingLoc>()))
    };
    match vm.heap.get(*id) {
        HeapData::List(list) => {
            preflight(list.items().len())?;
            Ok(list.items().cloned(vm.heap).collect())
        }
        HeapData::Tuple(tuple) => {
            preflight(tuple.as_slice().len())?;
            Ok(tuple.as_slice().iter().map(|v| v.clone_with_heap(vm.heap)).collect())
        }
        _ => Err(invalid_loc()),
    }
}

/// The dict a `Value::Ref` names; the caller checked it is one.
fn dict_of<'a>(value: &Value, vm: &'a VM<'_>) -> &'a Dict {
    let Value::Ref(id) = value else {
        unreachable!("line_from_dict checked for a dict")
    };
    match vm.heap.get(*id) {
        HeapData::Dict(dict) => dict,
        _ => unreachable!("line_from_dict checked for a dict"),
    }
}

/// A dict's entries as owned `(key, value)` snapshots, for callers that run
/// Python between steps.
pub(crate) fn dict_pairs(value: &Value, vm: &VM<'_>) -> Option<Vec<(Value, Value)>> {
    let Value::Ref(id) = value else { return None };
    match vm.heap.get(*id) {
        HeapData::Dict(dict) => Some(
            dict.iter()
                .map(|(k, v)| (k.clone_with_heap(vm.heap), v.clone_with_heap(vm.heap)))
                .collect(),
        ),
        _ => None,
    }
}

/// Arguments of `PydanticUserError(message, *, code)`; pydantic's errors name
/// the mixin that defines `__init__`.
#[derive(FromArgs)]
#[from_args(name = "PydanticErrorMixin.__init__", style = def)]
struct UserErrorArgs {
    message: Value,
    /// Required, but the derive needs a default for a keyword-only field.
    #[from_args(kw_only, default)]
    code: Option<Value>,
}

/// Arguments of `PydanticSchemaGenerationError(message)`, whose code is fixed.
#[derive(FromArgs)]
#[from_args(name = "PydanticSchemaGenerationError.__init__", style = def)]
struct SchemaGenerationErrorArgs {
    message: Value,
}

/// Calls the `PydanticUserError` or `PydanticSchemaGenerationError` class.
pub(crate) fn new_user_error(exc_type: ExcType, args: ArgValues, vm: &mut VM<'_>) -> RunResult<SimpleException> {
    let (message, code) = if exc_type == ExcType::PydanticSchemaGenerationError {
        let SchemaGenerationErrorArgs { message } = SchemaGenerationErrorArgs::from_args(args, vm)?;
        defer_drop!(message, vm);
        (str_string(message, vm)?, Some(SCHEMA_GENERATION_CODE.to_owned()))
    } else {
        let UserErrorArgs { message, code } = UserErrorArgs::from_args(args, vm)?;
        defer_drop!(message, vm);
        defer_drop!(code, vm);
        let code = match code {
            None => {
                return Err(ExcType::type_error_missing_kwonly_with_names(
                    "PydanticErrorMixin.__init__",
                    &["code"],
                ));
            }
            Some(Value::None) => None,
            Some(code) => Some(str_string(code, vm)?),
        };
        (str_string(message, vm)?, code)
    };
    Ok(user_error(exc_type, message, code))
}

/// A `PydanticUserError` (or subclass): `str()` is `message`, followed by the
/// documentation URL when there is a `code`.
pub(crate) fn user_error(exc_type: ExcType, message: String, code: Option<String>) -> SimpleException {
    let (text, data) = errors::user_error(message, code);
    SimpleException::new_msg(exc_type, text).with_data(ExcData::PydanticUser(Box::new(data)))
}

/// The `message` and `code` attributes of a `PydanticUserError`; `None` for any other name.
pub(crate) fn user_error_getattr<'h>(data: &PydanticUserErrorData, attr: &PyStr<'h>, vm: &VM<'h>) -> Option<Value> {
    match attr.static_string(vm) {
        Some(StaticStrings::Message) => Some(Value::from_str(data.message.clone(), vm.heap)),
        Some(StaticStrings::Code) => Some(
            data.code
                .as_ref()
                .map_or(Value::None, |code| Value::from_str(code.clone(), vm.heap)),
        ),
        _ => None,
    }
}

/// `TypeError: 'X' object is not an instance of 'Y'`, PyO3's wording for a
/// failed downcast in pydantic-core; `None` reads `'None' is not an instance of 'Y'`.
#[must_use]
pub(crate) fn type_error_not_instance(type_: &str, expected: &str) -> RunError {
    SimpleException::new_msg(ExcType::TypeError, not_instance_msg(type_, expected)).into()
}

/// `OverflowError: can't convert negative int to unsigned`, for a negative unsigned argument.
#[must_use]
fn overflow_error_negative_unsigned() -> RunError {
    SimpleException::new_msg(ExcType::OverflowError, "can't convert negative int to unsigned").into()
}

/// [`type_error_not_instance`] for a named argument: `argument 'a': 'X' object is not ...`.
#[must_use]
fn type_error_arg_not_instance(arg: &str, type_: &str, expected: &str) -> RunError {
    SimpleException::new_msg(
        ExcType::TypeError,
        format!("argument '{arg}': {}", not_instance_msg(type_, expected)),
    )
    .into()
}

/// The body of PyO3's downcast error, which names `None` without "object".
fn not_instance_msg(type_: &str, expected: &str) -> String {
    if type_ == "NoneType" {
        format!("'None' is not an instance of '{expected}'")
    } else {
        format!("'{type_}' object is not an instance of '{expected}'")
    }
}
