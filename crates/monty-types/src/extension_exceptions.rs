// Generated from crates/monty-pydantic/exceptions.rs. Run make generate-extension-exceptions.
//! Exception identities and owned payloads shared by workers and hosts.
//! The VM-specific operations live in the extension's VM bindings.
use std::{
    fmt::{self, Write},
    hash::{Hash, Hasher},
    mem,
};

use crate::{
    MontyObject,
    exceptions::{ExcData, ExcType},
    string_repr_fmt,
};

/// Supply the exception classes (Python name, boundary code, base, native identity)
/// and payloads (storage, type, accessor) to the boundary and VM table generators.
/// Codes, names and payload variant tags are persistent snapshot identities.
#[doc(hidden)]
#[macro_export]
macro_rules! extension_exceptions {
    ($consumer:ident $($args:tt)*) => {
        $consumer! {
            [
                ValidationError("pydantic_core._pydantic_core.ValidationError", 58, ValueError, 175),
                PydanticSerializationError("pydantic_core._pydantic_core.PydanticSerializationError", 59, ValueError, 176),
                PydanticUserError("pydantic.errors.PydanticUserError", 60, RuntimeError, 177),
                PydanticSchemaGenerationError("pydantic.errors.PydanticSchemaGenerationError", 61, PydanticUserError, 178)
            ]
            [
                Validation(Arc, ValidationErrorData, validation),
                PydanticUser(Box, PydanticUserErrorData, pydantic_user)
            ]
            $($args)*
        }
    };
}

/// The fields of a `pydantic.errors.PydanticUserError` (or subclass): the
/// message it was built with and its documentation code. The exception's own
/// message is `str(exc)`, which appends the documentation URL when `code` is set.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct PydanticUserErrorData {
    /// The `message` argument, which is also `exc.args[0]`.
    pub message: String,
    /// The `code` keyword, e.g. `schema-for-unknown-type`.
    pub code: Option<String>,
}

/// The payload of a `pydantic_core.ValidationError`: the title named in
/// `str(exc)`, which input mode raised it, and one entry per line error.
///
/// Inputs and context values are stored as [`MontyObject`] snapshots rather
/// than live sandbox references, so an exception stays plain data wherever it
/// is cloned or copied out of the sandbox. A value with no snapshot form (an
/// instance, a function) or one over the snapshot budget is kept as its repr.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ValidationErrorData {
    /// The validator's name: `int`, `list[int]`, a dataclass's class name.
    pub title: String,
    /// Whether the input was a Python value or JSON; a few messages differ.
    pub input_type: ValidationInputType,
    /// Every failure, in validation order.
    pub line_errors: Vec<ValidationLineError>,
}

/// One entry of a `ValidationError`, as `errors()` reports it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ValidationLineError {
    /// The catalogue type, e.g. `int_parsing`.
    pub error_type: String,
    /// Where the failure was, outermost first; empty at the root.
    pub loc: Vec<LocItem>,
    /// The rendered message.
    pub msg: String,
    /// A snapshot of the failing input.
    pub input: MontyObject,
    /// The Python type name of the input, as `str(exc)` reports `input_type=`.
    pub input_type_name: String,
    /// The template's parameters, in the catalogue's order; empty for most types.
    pub ctx: Vec<(String, MontyObject)>,
}

/// One step of a line error's location: a field or key name, or a sequence index.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum LocItem {
    /// A field name, dict key or union member name.
    Key(String),
    /// A sequence index or positional-argument index.
    Index(i64),
}

/// Which input mode a validation ran in; `errors()` renders a few messages
/// differently (`Input should be null` for JSON, `Input should be None` for Python).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ValidationInputType {
    Python,
    Json,
}

/// Hashes the parts an exception is compared by, skipping the value snapshots
/// (floats make [`MontyObject`] unhashable).
impl Hash for ValidationErrorData {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.title.hash(state);
        self.input_type.hash(state);
        for line in &self.line_errors {
            line.error_type.hash(state);
            line.loc.hash(state);
            line.msg.hash(state);
        }
    }
}

impl ExcData {
    /// The argument Python exposes can differ from the rendered exception message.
    #[doc(hidden)]
    #[must_use]
    pub fn extension_arg<'a>(&'a self, message: Option<&'a str>) -> Option<&'a str> {
        match self {
            Self::Validation(_) => None,
            Self::PydanticUser(data) => Some(&data.message),
            _ => message,
        }
    }

    /// Handle custom reprs, including for exceptions supplied by the host.
    #[doc(hidden)]
    pub fn extension_repr(&self, ty: ExcType, message: Option<&str>, f: &mut impl Write) -> Option<fmt::Result> {
        if ty == ExcType::ValidationError
            && let Some(message) = message
        {
            return Some(f.write_str(message));
        }
        if let Self::PydanticUser(data) = self {
            let name: &'static str = ty.into();
            let class = name.rsplit('.').next().unwrap_or(name);
            return Some(
                write!(f, "{class}(")
                    .and_then(|()| string_repr_fmt(&data.message, f))
                    .and_then(|()| f.write_char(')')),
            );
        }
        None
    }
}

impl ValidationErrorData {
    /// An exception copy shares the validator's input snapshots through an Arc.
    #[doc(hidden)]
    #[must_use]
    pub fn clone_size(&self) -> usize {
        0
    }
}

impl PydanticUserErrorData {
    /// A clone owns its box and copies both strings.
    #[doc(hidden)]
    #[must_use]
    pub fn clone_size(&self) -> usize {
        mem::size_of_val(self)
            .saturating_add(self.message.len())
            .saturating_add(self.code.as_ref().map_or(0, String::len))
    }
}
