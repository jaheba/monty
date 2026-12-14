//! Validation state shared by Python and streaming JSON inputs.
use crate::arena::ValidatorId;

/// How closely an input matched its validator, from pydantic-core: exact
/// (`1` for `int`), strict (`True` for `float`, an instance of a subclass) or
/// lax (`'1'` for `int`). A smart union prefers the most exact success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Exactness {
    Lax,
    Strict,
    Exact,
}

/// A coerced value with the exactness of its match.
pub struct Match<T> {
    pub value: T,
    pub exactness: Exactness,
}

impl<T> Match<T> {
    pub fn exact(value: T) -> Self {
        Self {
            value,
            exactness: Exactness::Exact,
        }
    }

    pub fn strict(value: T) -> Self {
        Self {
            value,
            exactness: Exactness::Strict,
        }
    }

    pub fn lax(value: T) -> Self {
        Self {
            value,
            exactness: Exactness::Lax,
        }
    }

    /// Records the match's exactness on `state` and yields the value.
    pub fn unpack<H>(self, state: &mut State<H>) -> T {
        state.floor_exactness(self.exactness);
        self.value
    }
}

/// Per-validation settings and the bookkeeping unions and the recursion
/// guard need.
pub struct State<H> {
    /// `strict=` from the call, overriding the lax defaults.
    pub strict: bool,
    /// The running exactness, tracked only inside a union.
    pub exactness: Option<Exactness>,
    /// How many dataclass fields the input set, a union tie-breaker.
    pub fields_set_count: Option<usize>,
    /// The `(object, validator)` pairs on the current descent, so a value
    /// that contains itself is reported rather than walked forever.
    pub recursion: Vec<(H, ValidatorId)>,
    /// Validator calls so far, for polling the time limit every few calls.
    pub steps: usize,
}

impl<H> State<H> {
    #[must_use]
    pub fn new(strict: bool) -> Self {
        Self {
            strict,
            exactness: None,
            fields_set_count: None,
            recursion: Vec::new(),
            steps: 0,
        }
    }

    /// Lowers the running exactness to `exactness` when inside a union.
    pub fn floor_exactness(&mut self, exactness: Exactness) {
        match self.exactness {
            None | Some(Exactness::Lax) => {}
            Some(Exactness::Strict) => {
                if exactness == Exactness::Lax {
                    self.exactness = Some(Exactness::Lax);
                }
            }
            Some(Exactness::Exact) => self.exactness = Some(exactness),
        }
    }

    pub fn add_fields_set(&mut self, count: usize) {
        *self.fields_set_count.get_or_insert(0) += count;
    }
}

/// Which container a sequence input is validated into; the lax rules differ
/// only in which input type counts as exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqKind {
    List,
    Tuple,
    Set,
    FrozenSet,
}

/// How an input supplies a namedtuple's arguments: pydantic accepts a dict
/// (a JSON object) as keywords and a sequence (a JSON array) as positionals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgumentsShape {
    Keywords,
    Positional,
    Other,
}

/// The shape of an input before coercion, for union pruning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Null,
    Bool,
    Int,
    Float,
    Str,
    Array,
    Object,
    Other,
}

impl Exactness {
    /// Smart unions prefer the most populated dataclass, breaking ties by exactness.
    #[must_use]
    pub fn beats(self, fields: Option<usize>, current: Self, current_fields: Option<usize>) -> bool {
        match (current_fields, fields) {
            (Some(cur), Some(new)) if cur != new => cur < new,
            _ => current < self,
        }
    }
}
