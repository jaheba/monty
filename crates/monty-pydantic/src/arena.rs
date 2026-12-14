//! The validator arena a `TypeAdapter` runs: one flat `Vec<Validator>` built
//! from a type hint, with validators referring to each other by [`ValidatorId`].
//!
//! A recursive type (a dataclass whose field names the class again) is an id
//! pointing at an earlier slot; there are no definitions or late binding. The
//! arena is owned by its `TypeAdapter` heap object, so the `Value`s it holds
//! (literal choices, dataclass defaults, class objects) are reference-counted
//! and cycle-collected with it, and the whole arena persists in dumps.

use std::{cell::RefCell, rc::Rc, slice};

use ahash::AHashMap;
use monty_types::{ResourceError, ResourceTracker};
use serde::{Deserialize, Serialize};

use crate::input::InputKind;

/// Leaves room on a 1 MiB stack for the VM and Pydantic's debug-build frames.
pub const MAX_NATIVE_DEPTH: usize = 64;

/// Index of a validator in its arena.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ValidatorId(u32);

impl ValidatorId {
    fn index(self) -> usize {
        self.0 as usize
    }
}

/// One node of the validator tree. Containers hold the ids of their item
/// validators; the leaves carry the coercion rules for one type.
#[derive(Debug, Serialize, Deserialize)]
pub enum Validator<V, K> {
    Any,
    None,
    Bool,
    Int,
    Float,
    Str,
    Bytes,
    DateTime,
    Date,
    Time,
    TimeDelta,
    Decimal,
    List(ValidatorId),
    Set(ValidatorId),
    FrozenSet(ValidatorId),
    /// `tuple[A, B]` has fixed `items`; for `tuple[A, ...]` the last item repeats.
    Tuple {
        items: Vec<ValidatorId>,
        variadic: bool,
    },
    Dict {
        key: ValidatorId,
        value: ValidatorId,
    },
    /// A smart-mode union: every member is tried and the most exact match wins.
    Union(Vec<ValidatorId>),
    /// `X | None`: `None` passes, anything else validates as `X`.
    Nullable(ValidatorId),
    Literal(LiteralValidator<V>),
    Dataclass(DataclassValidator<V, K>),
    NamedTuple(NamedTupleValidator<V>),
}

/// `Literal[...]`: the accepted values, matched by value and type.
#[derive(Debug, Serialize, Deserialize)]
pub struct LiteralValidator<V> {
    /// The choices in declaration order; OWNED references.
    pub choices: Vec<V>,
    /// `'a' or 'b'`: the `expected` context of a `literal_error`.
    pub expected: Rc<String>,
    /// `literal['a','b']`: the validator's name.
    pub name: String,
}

/// A stdlib `@dataclass`: its fields in signature order, validated from a dict
/// or passed through when the input is already an instance.
#[derive(Debug, Serialize, Deserialize)]
pub struct DataclassValidator<V, K> {
    /// The class object; an OWNED reference, so the arena keeps the class alive.
    pub class: V,
    /// The class name, which is also the validator's name.
    pub name: String,
    pub fields: Vec<FieldValidator<V, K>>,
    /// Whether the class defined `__post_init__`, called after the fields are set.
    pub post_init: bool,
}

/// One dataclass field.
#[derive(Debug, Serialize, Deserialize)]
pub struct FieldValidator<V, K> {
    pub name: K,
    pub validator: ValidatorId,
    pub default: FieldDefault<V>,
}

/// What a dataclass field gets when the input omits it.
#[derive(Debug, Serialize, Deserialize)]
pub enum FieldDefault<V> {
    Required,
    /// A default value; an OWNED reference.
    Value(V),
    /// A `default_factory` callable; an OWNED reference.
    Factory(V),
}

/// A `collections.namedtuple` class: positional or keyword arguments bound
/// to its fields, as pydantic's `call[Point]` validator does.
#[derive(Debug, Serialize, Deserialize)]
pub struct NamedTupleValidator<V> {
    /// The class object; an OWNED reference.
    pub class: V,
    pub name: String,
    pub field_names: Vec<String>,
    /// How many trailing fields have defaults; the class supplies the values.
    pub defaults: usize,
}

/// The validators of one `TypeAdapter`, with the root last built.
#[derive(Debug, Serialize, Deserialize)]
pub struct Arena<V, K> {
    validators: Vec<Validator<V, K>>,
    #[serde(skip)]
    union_member_names: RefCell<AHashMap<ValidatorId, Rc<String>>>,
}

impl<V, K> Default for Arena<V, K> {
    fn default() -> Self {
        Self {
            validators: Vec::new(),
            union_member_names: RefCell::default(),
        }
    }
}

impl<V, K> Arena<V, K> {
    /// Look up a validator by its index within this arena.
    #[must_use]
    pub fn get(&self, id: ValidatorId) -> &Validator<V, K> {
        &self.validators[id.index()]
    }

    /// Check growth before taking ownership. The caller releases the
    /// rejected validator with the same context that built it.
    ///
    /// # Panics
    /// The arena cannot hold more than 2^32 validators.
    pub fn try_push(
        &mut self,
        validator: Validator<V, K>,
        tracker: &ResourceTracker,
    ) -> Result<ValidatorId, (ResourceError, Validator<V, K>)> {
        let len = self.validators.len();
        if let Err(err) = tracker.check_growth(len, self.validators.capacity(), size_of::<Validator<V, K>>()) {
            return Err((err, validator));
        }
        let id = ValidatorId(u32::try_from(len).expect("arena ids fit u32"));
        self.validators.push(validator);
        Ok(id)
    }

    /// Complete a recursive class after walking its fields.
    pub fn fill(&mut self, id: ValidatorId, validator: Validator<V, K>) {
        self.validators[id.index()] = validator;
    }

    /// Release a partially built arena through its owner's cleanup context.
    #[must_use]
    pub fn into_validators(self) -> Vec<Validator<V, K>> {
        self.validators
    }

    /// Cache each union location label across failed inputs.
    pub fn union_member_name<E>(
        &self,
        id: ValidatorId,
        render: impl FnOnce() -> Result<String, E>,
    ) -> Result<Rc<String>, E> {
        if let Some(name) = self.union_member_names.borrow().get(&id) {
            return Ok(Rc::clone(name));
        }
        let name = Rc::new(render()?);
        self.union_member_names.borrow_mut().insert(id, Rc::clone(&name));
        Ok(name)
    }

    /// Stream a validator's name into a budgeted writer.
    pub fn write_name(
        &self,
        id: ValidatorId,
        mut write: impl FnMut(&str) -> Result<(), ResourceError>,
    ) -> Result<(), ResourceError> {
        self.write_nested(id, 1, &mut write)
    }

    /// Writes nested names without allocating a temporary string for each member.
    fn write_nested(
        &self,
        id: ValidatorId,
        depth: usize,
        out: &mut impl FnMut(&str) -> Result<(), ResourceError>,
    ) -> Result<(), ResourceError> {
        if depth > MAX_NATIVE_DEPTH {
            return Err(ResourceError::Recursion {
                limit: MAX_NATIVE_DEPTH,
                depth,
            });
        }
        let (prefix, items, sep, variadic): (&str, &[ValidatorId], &str, bool) = match self.get(id) {
            Validator::List(item) => ("list[", slice::from_ref(item), ",", false),
            Validator::Set(item) => ("set[", slice::from_ref(item), ",", false),
            Validator::FrozenSet(item) => ("frozenset[", slice::from_ref(item), ",", false),
            Validator::Tuple { items, variadic } => ("tuple[", items, ", ", *variadic),
            Validator::Union(choices) => ("union[", choices, ",", false),
            Validator::Nullable(inner) => ("nullable[", slice::from_ref(inner), ",", false),
            Validator::Dict { key, value } => {
                out("dict[")?;
                self.write_nested(*key, depth + 1, out)?;
                out(",")?;
                self.write_nested(*value, depth + 1, out)?;
                return out("]");
            }
            leaf => {
                return out(match leaf {
                    Validator::Any => "any",
                    Validator::None => "none",
                    Validator::Bool => "bool",
                    Validator::Int => "int",
                    Validator::Float => "float",
                    Validator::Str => "str",
                    Validator::Bytes => "bytes",
                    Validator::DateTime => "datetime",
                    Validator::Date => "date",
                    Validator::Time => "time",
                    Validator::TimeDelta => "timedelta",
                    Validator::Decimal => "decimal",
                    Validator::Literal(literal) => &literal.name,
                    Validator::Dataclass(dataclass) => &dataclass.name,
                    Validator::NamedTuple(named_tuple) => &named_tuple.name,
                    _ => unreachable!("container names are handled above"),
                });
            }
        };
        out(prefix)?;
        for (index, item) in items.iter().enumerate() {
            if index != 0 {
                out(sep)?;
            }
            self.write_nested(*item, depth + 1, out)?;
        }
        if variadic {
            out(", ...")?;
        }
        out("]")
    }

    /// Build a copy with distinct ownership of each value.
    pub fn copy_with(&self, tracker: &ResourceTracker, clone: impl Fn(&V) -> V) -> Result<Self, ResourceError>
    where
        K: Copy,
    {
        tracker.check_allocation(self.validators.len().saturating_mul(size_of::<Validator<V, K>>()))?;
        Ok(Self {
            validators: self
                .validators
                .iter()
                .map(|validator| validator.copy_with(&clone))
                .collect(),
            union_member_names: RefCell::default(),
        })
    }
}

impl<V, K> Validator<V, K> {
    /// A copy holding new references to the values this validator owns.
    fn copy_with(&self, clone: &impl Fn(&V) -> V) -> Self
    where
        K: Copy,
    {
        match self {
            Self::Any => Self::Any,
            Self::None => Self::None,
            Self::Bool => Self::Bool,
            Self::Int => Self::Int,
            Self::Float => Self::Float,
            Self::Str => Self::Str,
            Self::Bytes => Self::Bytes,
            Self::DateTime => Self::DateTime,
            Self::Date => Self::Date,
            Self::Time => Self::Time,
            Self::TimeDelta => Self::TimeDelta,
            Self::Decimal => Self::Decimal,
            Self::List(item) => Self::List(*item),
            Self::Set(item) => Self::Set(*item),
            Self::FrozenSet(item) => Self::FrozenSet(*item),
            Self::Tuple { items, variadic } => Self::Tuple {
                items: items.clone(),
                variadic: *variadic,
            },
            Self::Dict { key, value } => Self::Dict {
                key: *key,
                value: *value,
            },
            Self::Union(choices) => Self::Union(choices.clone()),
            Self::Nullable(inner) => Self::Nullable(*inner),
            Self::Literal(literal) => Self::Literal(LiteralValidator {
                choices: literal.choices.iter().map(clone).collect(),
                expected: literal.expected.clone(),
                name: literal.name.clone(),
            }),
            Self::Dataclass(dataclass) => Self::Dataclass(DataclassValidator {
                class: clone(&dataclass.class),
                name: dataclass.name.clone(),
                fields: dataclass
                    .fields
                    .iter()
                    .map(|field| FieldValidator {
                        name: field.name,
                        validator: field.validator,
                        default: match &field.default {
                            FieldDefault::Required => FieldDefault::Required,
                            FieldDefault::Value(value) => FieldDefault::Value(clone(value)),
                            FieldDefault::Factory(factory) => FieldDefault::Factory(clone(factory)),
                        },
                    })
                    .collect(),
                post_init: dataclass.post_init,
            }),
            Self::NamedTuple(named_tuple) => Self::NamedTuple(NamedTupleValidator {
                class: clone(&named_tuple.class),
                name: named_tuple.name.clone(),
                field_names: named_tuple.field_names.clone(),
                defaults: named_tuple.defaults,
            }),
        }
    }

    /// Visits every `Value` the validator owns, mutably.
    fn for_each_value_mut(&mut self, visit: &mut impl FnMut(&mut V)) {
        match self {
            Self::Literal(literal) => literal.choices.iter_mut().for_each(&mut *visit),
            Self::Dataclass(dataclass) => {
                visit(&mut dataclass.class);
                for field in &mut dataclass.fields {
                    if let FieldDefault::Value(value) | FieldDefault::Factory(value) = &mut field.default {
                        visit(value);
                    }
                }
            }
            Self::NamedTuple(named_tuple) => visit(&mut named_tuple.class),
            _ => {}
        }
    }

    /// Visits every `Value` the validator owns.
    fn for_each_value(&self, visit: &mut impl FnMut(&V)) {
        match self {
            Self::Literal(literal) => literal.choices.iter().for_each(&mut *visit),
            Self::Dataclass(dataclass) => {
                visit(&dataclass.class);
                for field in &dataclass.fields {
                    if let FieldDefault::Value(value) | FieldDefault::Factory(value) = &field.default {
                        visit(value);
                    }
                }
            }
            Self::NamedTuple(named_tuple) => visit(&named_tuple.class),
            _ => {}
        }
    }
}

impl<V, K> Validator<V, K> {
    /// Whether a validator could accept an input of `kind`, for skipping union
    /// members whose token kind rules them out before they run.
    #[must_use]
    pub fn might_match(&self, kind: InputKind) -> bool {
        match (self, kind) {
            (_, InputKind::Other) => true,
            (Self::None, kind) => kind == InputKind::Null,
            (Self::Nullable(_) | Self::Union(_) | Self::Any | Self::Literal(_), _) => true,
            (Self::List(_) | Self::Set(_) | Self::FrozenSet(_) | Self::Tuple { .. }, kind) => kind == InputKind::Array,
            (Self::Dict { .. } | Self::Dataclass(_), kind) => kind == InputKind::Object,
            (Self::NamedTuple(_), kind) => matches!(kind, InputKind::Array | InputKind::Object),
            (_, InputKind::Null | InputKind::Array | InputKind::Object) => false,
            _ => true,
        }
    }
}

/// A built `TypeAdapter`.
#[derive(Debug, Serialize, Deserialize)]
pub struct TypeAdapter<V, K> {
    arena: Rc<Arena<V, K>>,
    root: ValidatorId,
    /// The root validator's name: the `ValidationError` title.
    title: Rc<String>,
    /// The hint the adapter was built from, an OWNED reference; `repr()`
    /// displays it on demand, as pydantic's `__repr__` does.
    hint: V,
}

impl<V, K> TypeAdapter<V, K> {
    /// Take ownership of a type hint and its compiled validators.
    pub fn new(arena: Arena<V, K>, root: ValidatorId, title: Rc<String>, hint: V) -> Self {
        Self {
            arena: Rc::new(arena),
            root,
            title,
            hint,
        }
    }

    /// The original type hint, used for the adapter's repr.
    pub fn hint(&self) -> &V {
        &self.hint
    }

    /// A validation can call Python while holding this handle. The caller
    /// keeps the adapter alive until the handle is released.
    pub fn handle(&self) -> (Rc<Arena<V, K>>, ValidatorId, Rc<String>) {
        (Rc::clone(&self.arena), self.root, Rc::clone(&self.title))
    }

    /// Enumerate references held by both the hint and the graph.
    pub fn visit(&self, mut visit: impl FnMut(&V)) {
        visit(&self.hint);
        for validator in &self.arena.validators {
            validator.for_each_value(&mut visit);
        }
    }

    /// Give the collector mutable access once all in-flight validations have returned.
    ///
    /// # Panics
    /// All handles returned by [`Self::handle`] must have been dropped.
    pub fn visit_mut(&mut self, mut visit: impl FnMut(&mut V)) {
        visit(&mut self.hint);
        let arena = Rc::get_mut(&mut self.arena).expect("a freed adapter's arena is unshared");
        for validator in &mut arena.validators {
            validator.for_each_value_mut(&mut visit);
        }
    }

    /// Consume the adapter once all in-flight validations have returned.
    ///
    /// # Panics
    /// All handles returned by [`Self::handle`] must have been dropped.
    pub fn into_parts(self) -> (V, Arena<V, K>) {
        (
            self.hint,
            Rc::into_inner(self.arena).expect("a freed adapter's arena is unshared"),
        )
    }

    /// Copy the validator graph and retain each owned object exactly once.
    pub fn copy_with(&self, tracker: &ResourceTracker, clone: impl Fn(&V) -> V) -> Result<Self, ResourceError>
    where
        K: Copy,
    {
        let arena = self.arena.copy_with(tracker, &clone)?;
        Ok(Self::new(arena, self.root, Rc::clone(&self.title), clone(&self.hint)))
    }
}
