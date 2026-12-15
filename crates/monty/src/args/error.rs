//! CPython wording for native argument errors. The binder decides which
//! check fails first, including when a leftover keyword can be reported.

use std::{fmt, ops::RangeInclusive};

use super::{ArgRange, ErrorFamily, ParamKind, ParamSpec};
use crate::exception_private::{Arity, ExcType, ExcTypeExt, RunError};

impl Arity {
    /// Fixed C signatures qualify the positional count, except that unary
    /// methods report excess arguments against the total limit of one.
    #[cold]
    pub(super) fn c_positional(self, name: &str, given: usize) -> RunError {
        match self {
            Self::Exactly(1) if given > 1 => Self::AtMost(1).takes(name, given),
            Self::Exactly(_) => self.positional(name, given),
            _ => self.takes(name, given),
        }
    }

    pub(super) fn check(range: impl Into<ArgRange>, given: usize) -> Result<(), Self> {
        let ArgRange(range) = range.into();
        if range.contains(&given) {
            Ok(())
        } else {
            Err(Self::mismatch(range, given))
        }
    }

    /// Report a count already rejected by a positional slice pattern.
    #[cold]
    pub(crate) fn expected_range(name: &str, range: RangeInclusive<usize>, given: usize) -> RunError {
        Self::mismatch(range, given).expected(name, given)
    }

    /// Both tuple parsers collapse a fixed range to an exact count.
    fn mismatch(range: RangeInclusive<usize>, given: usize) -> Self {
        debug_assert!(!range.contains(&given));
        let (min, max) = range.into_inner();
        if min == max {
            Self::Exactly(min)
        } else if given < min {
            Self::AtLeast(min)
        } else {
            Self::AtMost(max)
        }
    }
}

impl ParamSpec {
    /// Anonymous C format strings omit the callable's name and parentheses.
    fn descriptor(&self) -> impl fmt::Display {
        fmt::from_fn(|f| match self.family {
            ErrorFamily::C { .. } => f.write_str("function"),
            _ => write!(f, "{}()", self.func_name),
        })
    }

    #[cold]
    pub(super) fn duplicate_error(&self, index: usize) -> RunError {
        let param = &self.params[index];
        let key = param.name;
        if param.kind == ParamKind::KwOnly {
            return ExcType::type_error_multiple_values(self.func_name, key);
        }
        match self.family {
            ErrorFamily::Def | ErrorFamily::Unpack | ErrorFamily::ParseTuple => {
                ExcType::type_error_duplicate_arg(self.func_name, key)
            }
            _ => ExcType::type_error(format_args!(
                "argument for {} given by name ('{key}') and position ({})",
                self.descriptor(),
                index + 1
            )),
        }
    }

    #[cold]
    pub(super) fn unexpected_keyword(&self, key: &str) -> RunError {
        match self.family {
            ErrorFamily::C { .. } => {
                ExcType::type_error(format_args!("this function got an unexpected keyword argument '{key}'"))
            }
            _ => ExcType::type_error_unexpected_keyword(self.kwarg_error_name.unwrap_or(self.func_name), key),
        }
    }

    /// Only C parsers report missing slots individually during conversion.
    #[cold]
    pub(super) fn missing_error(&self, index: usize) -> RunError {
        let key = self.params[index].name;
        match self.family {
            ErrorFamily::C { .. } | ErrorFamily::CNamed { .. } if index < self.n_positional => {
                ExcType::type_error(format_args!(
                    "{} missing required argument '{key}' (pos {})",
                    self.descriptor(),
                    index + 1
                ))
            }
            ErrorFamily::C { .. } | ErrorFamily::CNamed { .. } => {
                ExcType::type_error_missing_kwonly_with_names(self.func_name, &[key])
            }
            _ => ExcType::type_error_missing_positional_with_names(self.func_name, &[key]),
        }
    }

    #[cold]
    pub(super) fn total_error(&self, n_pos: usize, n_kw: usize) -> RunError {
        let max = self.params.len();
        let total = n_pos + n_kw;
        match self.family {
            ErrorFamily::C { .. } => anonymous_overflow(max, total, ""),
            _ if n_pos == 0 => Arity::AtMost(max).keyword(self.func_name, total),
            _ => Arity::AtMost(max).takes(self.func_name, total),
        }
    }

    /// Tuple parsers accept only positionals and differ only in wording.
    pub(super) fn check_tuple(&self, given: usize) -> Result<(), RunError> {
        Arity::check(self.n_required_positional..=self.n_positional, given).map_err(|arity| match self.family {
            ErrorFamily::ParseTuple => arity.takes(self.func_name, given),
            _ => arity.expected(self.func_name, given),
        })
    }

    #[cold]
    pub(super) fn positional_error(&self, n_pos: usize, n_kw: usize) -> RunError {
        let name = self.func_name;
        let (min, max) = (self.n_required_positional, self.n_positional);
        let total = n_pos + n_kw;
        let slots = self.params.len();

        // Vectorcall bypasses the clinic parser when no keywords were passed.
        if self.vectorcall && n_kw == 0 && n_pos > max {
            return Arity::AtMost(max).expected(name, n_pos);
        }
        // With a keyword-only tail, named C parsers report an exact positional
        // count for fixed signatures, unless overflow exceeds all slots.
        let too_few = n_pos < self.n_required_pos_only;
        if matches!(self.family, ErrorFamily::CNamed { positional_pivot: true })
            && min == max
            && (too_few || total <= slots)
        {
            return Arity::Exactly(max).positional(name, n_pos);
        }
        if too_few {
            return Arity::AtLeast(self.n_required_pos_only).positional(name, n_pos);
        }
        if self.n_required_pos_only > 0 {
            return Arity::AtMost(max).takes(name, total);
        }

        // With a keyword-only tail, blame the total only once it exceeds
        // every slot. Named parsers count just positionals in the other case.
        match self.family {
            ErrorFamily::C { positional_pivot: true } if total <= slots => {
                anonymous_overflow(max, total, "positional ")
            }
            ErrorFamily::CNamed { positional_pivot: true } if total <= slots => {
                Arity::AtMost(max).positional(name, n_pos)
            }
            ErrorFamily::C { .. } | ErrorFamily::CNamed { .. } => self.total_error(n_pos, n_kw),
            _ => Arity::AtMost(max).expected(name, total),
        }
    }
}

/// The anonymous parser always uses the plural, even for a limit of one.
fn anonymous_overflow(max: usize, total: usize, kind: &str) -> RunError {
    ExcType::type_error(format_args!(
        "function takes at most {max} {kind}arguments ({total} given)"
    ))
}

#[cfg(test)]
#[path = "../../tests/unit/arg_range.rs"]
mod tests;
