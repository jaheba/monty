//! Pydantic module, type adapters and validator graphs for Monty.
//!
//! The embedding interpreter supplies the value and field-name handles. The
//! graph owns its values, including class objects and default factories.

pub mod arena;
pub mod catalogue;
pub mod coerce;
pub mod errors;
pub mod input;
mod strings;

use std::fmt::Write;

pub use arena::TypeAdapter;
use monty_types::{
    MontyTimeDelta,
    extension::{Export, ModuleDef},
};

/// The version whose messages, URLs and API this module follows.
pub const VERSION: &str = "2.14.4";

/// Supply the native payloads and shared exception types to each table generator.
/// The numeric identity is part of the snapshot format.
#[doc(hidden)]
#[macro_export]
macro_rules! classes {
    ($consumer:ident $($args:tt)*) => {
        $consumer! {
            [TypeAdapter("TypeAdapter", "pydantic.type_adapter", 174)]
            [ValidationError, PydanticUserError, PydanticSchemaGenerationError]
            $($args)*
        }
    };
}

macro_rules! exports {
    ([$($class:ident($name:literal, $module:literal, $id:literal)),*] [$($exc:ident),*]) => {
        /// The public Python namespace.
        pub const MODULE: ModuleDef = ModuleDef::new("pydantic", &[
            $((stringify!($exc), Export::Class(stringify!($exc))),)*
            $(($name, Export::Class($name)),)*
            ("__version__", Export::Str(VERSION)),
            ("VERSION", Export::Str(VERSION)),
        ]);
    };
}
classes!(exports);

/// `speedate`'s duration form: `[-]P[<years>Y][<days>D][T[<hours>H][<minutes>M][<seconds>[.f]S]]`, `PT0S` for zero.
#[must_use]
pub fn timedelta(delta: &MontyTimeDelta) -> String {
    // `i128`: the largest `timedelta` (999 999 999 days) overflows an `i64` of microseconds.
    let total_micros = i128::from(delta.days) * 86_400_000_000
        + i128::from(delta.seconds) * 1_000_000
        + i128::from(delta.microseconds);
    let positive = total_micros >= 0;
    let total_micros = total_micros.unsigned_abs();
    let micros = total_micros % 1_000_000;
    let total_seconds = total_micros / 1_000_000;
    let days = total_seconds / 86_400;
    let seconds = total_seconds % 86_400;
    let mut out = String::new();
    if !positive {
        out.push('-');
    }
    out.push('P');
    if days != 0 {
        let years = days / 365;
        if years != 0 {
            write!(out, "{years}Y").expect("writing to String cannot fail");
        }
        let days = days % 365;
        if days != 0 {
            write!(out, "{days}D").expect("writing to String cannot fail");
        }
    }
    if seconds != 0 || micros != 0 {
        out.push('T');
        let (hours, minutes, secs) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
        if hours != 0 {
            write!(out, "{hours}H").expect("writing to String cannot fail");
        }
        if minutes != 0 {
            write!(out, "{minutes}M").expect("writing to String cannot fail");
        }
        if secs != 0 || micros != 0 {
            write!(out, "{secs}").expect("writing to String cannot fail");
            if micros != 0 {
                let fraction = format!("{micros:06}");
                write!(out, ".{}", fraction.trim_end_matches('0')).expect("writing to String cannot fail");
            }
            out.push('S');
        }
    }
    if seconds == 0 && micros == 0 && days == 0 {
        out.push_str("T0S");
    }
    out
}

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

/// Operations that require the live interpreter. Hosts only need the exception schema.
#[doc(hidden)]
#[macro_export]
macro_rules! exception_hooks {
    ($root:ident $consumer:ident $($args:tt)*) => {
        $consumer! {
            [
                PydanticUserError => $root::modules::pydantic::errors::new_user_error,
                PydanticSchemaGenerationError => $root::modules::pydantic::errors::new_user_error
            ]
            [ValidationError => $root::modules::pydantic::errors::ValidationMethods]
            [
                Validation => $root::modules::pydantic::errors::getattr,
                PydanticUser => $root::modules::pydantic::errors::user_error_getattr
            ]
            [Validation => $root::modules::pydantic::errors::call_method]
            $($args)*
        }
    };
}
