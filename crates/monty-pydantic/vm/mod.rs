//! Interpreter bindings for `monty-pydantic`.
//!
//! The extension owns the validator graph, scalar coercions, union scoring and
//! error catalogue. This module reads live hints and inputs, constructs Python
//! values and binds exception methods to the interpreter.

pub(crate) mod arena;
pub(crate) mod build;
pub(crate) mod catalogue;
pub(crate) mod coerce;
pub(crate) mod errors;
pub(crate) mod input;
pub(crate) mod iso;
pub(crate) mod json_input;
pub(crate) mod json_writer;
pub(crate) mod python_input;
pub(crate) mod serialize;
pub(crate) mod snapshot;
pub(crate) mod type_adapter;
pub(crate) mod validate;

pub(crate) use monty_pydantic::arena::MAX_NATIVE_DEPTH;
