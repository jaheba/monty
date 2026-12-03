use std::{mem, sync::Arc};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::ModuleCache;
use crate::{
    builtins::BuiltinName,
    heap::{ContainsHeap, DropWithContext},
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
        mem::take(&mut self.globals).0.drop_with(heap);
        mem::take(&mut self.modules).drop_with(heap);
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct GlobalSlots(Vec<GlobalSlot>);

#[derive(Debug)]
enum GlobalSlot {
    Global(Value),
    Builtin(BuiltinName),
}

// The builtin payload fits beside an unused Value discriminant.
const _: () = assert!(mem::size_of::<GlobalSlot>() == mem::size_of::<Value>());

impl Serialize for GlobalSlot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Global(value) => value.serialize(serializer),
            // A cached builtin is still unbound in the dump.
            Self::Builtin(_) => Value::Undefined.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for GlobalSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Value::deserialize(deserializer).map(Self::Global)
    }
}

impl<C: ContainsHeap> DropWithContext<C> for GlobalSlot {
    fn drop_with(self, ctx: &mut C) {
        if let Self::Global(value) = self {
            value.drop_with(ctx);
        }
    }
}

impl GlobalSlots {
    pub(crate) fn ensure_len(&mut self, len: usize) {
        if self.0.len() < len {
            self.0.resize_with(len, || GlobalSlot::Global(Value::Undefined));
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// Reads the binding only, for namespace inspection and deletion.
    pub(crate) fn get(&self, index: usize) -> Option<&Value> {
        match self.0.get(index)? {
            GlobalSlot::Global(Value::Undefined) | GlobalSlot::Builtin(_) => None,
            GlobalSlot::Global(value) => Some(value),
        }
    }

    #[inline]
    pub(super) fn load(&self, index: usize, heap: &impl ContainsHeap) -> Value {
        match &self.0[index] {
            GlobalSlot::Global(value) => value.clone_with_heap(heap),
            GlobalSlot::Builtin(builtin) => builtin.value(),
        }
    }

    pub(super) fn cache_builtin(&mut self, index: usize, builtin: BuiltinName) {
        debug_assert!(matches!(self.0[index], GlobalSlot::Global(Value::Undefined)));
        self.0[index] = GlobalSlot::Builtin(builtin);
    }

    #[inline]
    pub(super) fn store(&mut self, index: usize, value: Value, heap: &mut impl ContainsHeap) {
        mem::replace(&mut self.0[index], GlobalSlot::Global(value)).drop_with(heap);
    }
}

impl<C: ContainsHeap> DropWithContext<C> for ExecutionState {
    fn drop_with(mut self, ctx: &mut C) {
        self.clear_heap_values(ctx);
    }
}
