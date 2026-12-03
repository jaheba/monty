use std::{mem, sync::Arc};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ModuleCache;
use crate::{
    builtins::BuiltinName,
    heap::{ContainsHeap, DropWithContext},
    intern::Interns,
    name_map::NameMap,
    types::SessionRandom,
    value::Value,
};

/// State shared by all VM turns of a run or REPL session.
#[derive(Debug)]
pub(crate) struct ExecutionState {
    /// Global values indexed by the session's name slots.
    pub(crate) globals: GlobalSlots,
    /// Virtual working directory, including changes made by `os.chdir`.
    pub(crate) cwd: Arc<str>,
    /// The module generator and state for initializing unseeded generators.
    pub(crate) random: SessionRandom,
    /// Imported file modules, including any whose body is still executing.
    pub(crate) modules: ModuleCache,
}

impl ExecutionState {
    /// Initializes a run or session before its first turn.
    pub(crate) fn new(cwd: Arc<str>) -> Self {
        Self {
            globals: GlobalSlots::default(),
            cwd,
            random: SessionRandom::default(),
            modules: ModuleCache::default(),
        }
    }

    /// Releases the session's owned heap references before its heap is dropped.
    pub(crate) fn clear_heap_values(&mut self, heap: &mut impl ContainsHeap) {
        mem::take(&mut self.globals).slots.drop_with(heap);
        mem::take(&mut self.modules).drop_with(heap);
    }
}

/// Bound globals and their builtin fallbacks share a slot. Dumps store only
/// the bound values because the fallbacks can be rebuilt from the name table.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct GlobalSlots {
    slots: Vec<GlobalSlot>,
    #[serde(skip)]
    cached: usize,
}

/// An unbound slot holds either its builtin fallback or `Value::Undefined`.
#[derive(Debug)]
enum GlobalSlot {
    Value(Value),
    UnboundBuiltin(BuiltinName),
}

// Rust can use an unused Value discriminant for UnboundBuiltin.
const _: () = assert!(mem::size_of::<GlobalSlot>() == mem::size_of::<Value>());

impl GlobalSlot {
    fn unbound(builtin: Option<BuiltinName>) -> Self {
        builtin.map_or(Self::Value(Value::Undefined), Self::UnboundBuiltin)
    }

    fn binding(&self) -> Option<&Value> {
        match self {
            Self::Value(Value::Undefined) | Self::UnboundBuiltin(_) => None,
            Self::Value(value) => Some(value),
        }
    }
}

impl Serialize for GlobalSlot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Value(value) => value.serialize(serializer),
            Self::UnboundBuiltin(_) => Value::Undefined.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for GlobalSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Value::deserialize(deserializer).map(Self::Value)
    }
}

impl<C: ContainsHeap> DropWithContext<C> for GlobalSlot {
    fn drop_with(self, ctx: &mut C) {
        if let Self::Value(value) = self {
            value.drop_with(ctx);
        }
    }
}

impl GlobalSlots {
    /// Builds the fallback for slots added by compilation, import, or restore.
    pub(crate) fn sync_names(&mut self, names: &NameMap, interns: &Interns) {
        let names = names.names();
        if self.cached == names.len() {
            return;
        }

        let existing = self.slots.len();
        for (slot, &name) in self.slots[self.cached..].iter_mut().zip(&names[self.cached..]) {
            if matches!(slot, GlobalSlot::Value(Value::Undefined)) {
                *slot = GlobalSlot::unbound(interns.builtin_name(name));
            }
        }
        self.slots.extend(
            names[existing..]
                .iter()
                .map(|&name| GlobalSlot::unbound(interns.builtin_name(name))),
        );
        self.cached = names.len();
    }

    /// Loads the bound value, falling back to the builtin when the slot is empty.
    #[inline]
    pub(super) fn load(&self, index: usize, heap: &impl ContainsHeap) -> Value {
        match &self.slots[index] {
            GlobalSlot::Value(value) => value.clone_with_heap(heap),
            GlobalSlot::UnboundBuiltin(builtin) => builtin.value(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }

    /// Reads the binding only. Used when testing whether a global was defined.
    pub(crate) fn get(&self, index: usize) -> Option<&Value> {
        self.slots.get(index).and_then(GlobalSlot::binding)
    }

    #[inline]
    pub(super) fn bind(&mut self, index: usize, value: Value, heap: &mut impl ContainsHeap) {
        debug_assert!(!matches!(value, Value::Undefined));
        mem::replace(&mut self.slots[index], GlobalSlot::Value(value)).drop_with(heap);
    }

    pub(super) fn unbind(&mut self, index: usize, builtin: Option<BuiltinName>, heap: &mut impl ContainsHeap) {
        mem::replace(&mut self.slots[index], GlobalSlot::unbound(builtin)).drop_with(heap);
    }
}

impl<C: ContainsHeap> DropWithContext<C> for ExecutionState {
    fn drop_with(mut self, ctx: &mut C) {
        self.clear_heap_values(ctx);
    }
}
