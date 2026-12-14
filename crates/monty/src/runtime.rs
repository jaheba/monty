//! Compile-time composition for a single worker executable.
//!
//! The first use freezes the process definition. Only the definition is shared.
//! Module objects, generators and class instances still belong to individual VMs.

use std::sync::OnceLock;

#[cfg(feature = "pydantic")]
pub use monty_pydantic::MODULE as PYDANTIC;
pub use monty_types::extension::{Export, ModuleDef};
use monty_types::{BuiltinsFunctions, InvalidInputError, SANDBOX_MODULE_NAMES, extension::same};

use crate::{
    args::ArgValues,
    builtins::Builtins,
    bytecode::{CallResult, VM},
    exception_private::{ExcType, ExcTypeExt, RunResult},
    heap::{HeapData, HeapId},
    intern::StaticStrings,
    modules::{ModuleFunctions, StandardLib},
    object_bridge::MontyObjectExt,
    types::{Module, Type},
    value::Value,
};

/// Modules selected by a worker. A linked list lets constant evaluation compose
/// any number of changes without allocating or reserving a fixed-size table.
#[derive(Clone, Copy)]
#[must_use]
pub struct RuntimeDef {
    standard: bool,
    disabled: [u64; 4],
    seed: Option<u64>,
    change: Option<(&'static Self, &'static str, Selection)>,
}

#[derive(Clone, Copy)]
enum Selection {
    Stock,
    Linked(ModuleDef),
    Hidden,
}

static STANDARD: RuntimeDef = RuntimeDef::standard();
static ACTIVE: OnceLock<(&RuntimeDef, &'static str)> = OnceLock::new();

pub(crate) fn active() -> &'static RuntimeDef {
    ACTIVE.get_or_init(|| (&STANDARD, "")).0
}

pub(crate) fn snapshot_tag() -> &'static str {
    ACTIVE.get_or_init(|| (&STANDARD, "")).1
}

impl RuntimeDef {
    /// All modules and builtins compiled into this worker.
    pub const fn standard() -> Self {
        const CORE: RuntimeDef = RuntimeDef {
            standard: true,
            ..RuntimeDef::minimal()
        };
        #[cfg(feature = "pydantic")]
        {
            CORE.update(PYDANTIC.name(), Selection::Linked(PYDANTIC))
        }
        #[cfg(not(feature = "pydantic"))]
        {
            CORE
        }
    }

    /// Keep the core language and builtin namespace, with no bundled imports.
    pub const fn minimal() -> Self {
        Self {
            standard: false,
            disabled: [0; 4],
            seed: None,
            change: None,
        }
    }

    /// Remove a builtin function from name resolution and call dispatch.
    pub const fn without_builtin(mut self, function: BuiltinsFunctions) -> Self {
        let id = function as usize;
        self.disabled[id / 64] |= 1 << (id % 64);
        self
    }

    pub(crate) fn allows(&self, function: BuiltinsFunctions) -> bool {
        let id = function as usize;
        self.disabled[id / 64] & (1 << (id % 64)) == 0
    }

    /// Override the session seed and prohibit Python reseeding and state injection.
    pub const fn with_fixed_seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
        self
    }

    pub(crate) fn seed(&self) -> Option<u64> {
        self.seed
    }

    /// Add a native module.
    ///
    /// ```compile_fail
    /// use monty::runtime::{RuntimeDef, PYDANTIC};
    /// const BAD: RuntimeDef = RuntimeDef::standard().with_module(PYDANTIC);
    /// ```
    ///
    /// # Panics
    /// The import name must be free.
    pub const fn with_module(&'static self, module: ModuleDef) -> Self {
        assert!(!self.enabled(module.name()), "module already present");
        self.update(module.name(), Selection::Linked(module))
    }

    /// Replace a module of the same name.
    ///
    /// # Panics
    /// The original must already be present.
    pub const fn replace_module(&'static self, module: ModuleDef) -> Self {
        assert!(self.enabled(module.name()), "missing module to replace");
        self.update(module.name(), Selection::Linked(module))
    }

    /// Remove a bundled or linked module, reserving its name against host fallback.
    ///
    /// # Panics
    /// The module must be present.
    pub const fn without_module(&'static self, name: &'static str) -> Self {
        assert!(self.enabled(name), "missing module to remove");
        self.update(name, Selection::Hidden)
    }

    /// Include a stock module in a minimal runtime or restore a removed module.
    ///
    /// # Panics
    /// The name must belong to a bundled module and be free.
    pub const fn with_standard_module(&'static self, name: &'static str) -> Self {
        assert!(bundled(name) && !self.enabled(name), "expected absent bundled module");
        #[cfg(feature = "pydantic")]
        if same(name, PYDANTIC.name()) {
            return self.with_module(PYDANTIC);
        }
        self.update(name, Selection::Stock)
    }

    const fn update(&'static self, name: &'static str, module: Selection) -> Self {
        if let Selection::Linked(def) = module {
            let mut i = 0;
            while i < def.exports().len() {
                if let Export::Class(class) = def.exports()[i].1 {
                    assert!(extension_type(class).is_some(), "unregistered extension class");
                }
                i += 1;
            }
        }
        assert!(!same(name, "posixpath"), "os owns its posixpath dependency");
        Self {
            change: Some((self, name, module)),
            ..*self
        }
    }

    const fn enabled(&self, name: &str) -> bool {
        match self.lookup(name) {
            Some(module) => !matches!(module, Selection::Hidden),
            None => self.standard && bundled(name),
        }
    }

    const fn lookup(&self, name: &str) -> Option<Selection> {
        let mut current = self;
        while let Some((parent, key, module)) = current.change {
            if same(key, name) {
                return Some(module);
            }
            current = parent;
        }
        None
    }

    /// Freeze this definition before running any Monty code. Give each
    /// incompatible build a distinct snapshot tag, including after reordering exports.
    ///
    /// # Panics
    /// Panics if the tag is empty or Monty has already been initialized.
    pub fn install(&'static self, tag: &'static str) {
        assert!(!tag.is_empty() && !tag.contains('\0'), "invalid runtime snapshot tag");
        assert!(ACTIVE.set((self, tag)).is_ok(), "Monty already initialized");
    }
}

const fn bundled(name: &str) -> bool {
    if !cfg!(feature = "pydantic") && same(name, "pydantic") {
        return false;
    }
    let mut i = 0;
    while i < SANDBOX_MODULE_NAMES.len() {
        if same(SANDBOX_MODULE_NAMES[i], name) {
            return true;
        }
        i += 1;
    }
    false
}

impl RuntimeDef {
    fn select(&self, name: &str) -> Selection {
        let key = if matches!(name, "os.path" | "posixpath") {
            "os"
        } else {
            name
        };
        let selection = self.lookup(key).unwrap_or_else(|| {
            if !cfg!(feature = "pydantic") && key == "pydantic" {
                Selection::Hidden
            } else if self.standard || !bundled(key) {
                Selection::Stock
            } else {
                Selection::Hidden
            }
        });
        match selection {
            Selection::Linked(_) if name != key => Selection::Hidden,
            _ => selection,
        }
    }

    pub(crate) fn names(&self) -> Vec<&'static str> {
        let mut names: Vec<_> = StandardLib::names()
            .filter(|name| matches!(self.select(name), Selection::Stock))
            .collect();
        let mut current = self;
        while let Some((parent, key, _)) = current.change {
            if matches!(self.select(key), Selection::Linked(_)) && !names.contains(&key) {
                names.push(key);
            }
            current = parent;
        }
        names
    }
}

/// Resolved before borrowing the VM mutably, including for ForwardRef globals.
pub(crate) enum NativeModule {
    Standard(StaticStrings, StandardLib),
    Linked(ModuleDef),
}

impl NativeModule {
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Standard(_, StandardLib::OsPath) => "posixpath",
            Self::Standard(name, _) => (*name).into(),
            Self::Linked(def) => def.name(),
        }
    }

    pub(crate) fn create(self, vm: &mut VM<'_>) -> HeapId {
        match self {
            Self::Standard(_, module) => module.create(vm),
            Self::Linked(def) => create(def, vm),
        }
    }
}

/// A hidden name stops here. Only a miss can fall through to the host.
pub(crate) fn resolve(name: &str, key: Option<StaticStrings>) -> RunResult<Option<NativeModule>> {
    match active().select(name) {
        Selection::Hidden => Err(ExcType::module_not_found_error(name, None)),
        Selection::Linked(def) => Ok(Some(NativeModule::Linked(def))),
        Selection::Stock => {
            Ok(key.and_then(|key| StandardLib::from_static(key).map(|module| NativeModule::Standard(key, module))))
        }
    }
}

macro_rules! extension_type_lookup {
    ([$($class:ident($name:literal, $module:literal, $id:literal)),*] [$($exc:ident),*]) => {
        const fn extension_type(name: &str) -> Option<Type> {
            const TYPES: &[(&str, Type)] = &[$(($name, Type::$class),)* $((stringify!($exc), Type::$exc),)*];
            let mut i = 0;
            while i < TYPES.len() {
                if same(name, TYPES[i].0) {
                    return Some(TYPES[i].1);
                }
                i += 1;
            }
            None
        }
    };
}

extension_classes!(extension_type_lookup);

fn create(module: ModuleDef, vm: &mut VM<'_>) -> HeapId {
    let mut result = Module::linked(module.name(), vm.interns);
    for (index, &(name, export)) in module.exports().iter().enumerate() {
        let value = match export {
            Export::Str(text) => Value::InternString(vm.interns.intern_runtime(text)),
            Export::Class(class) => {
                Value::Builtin(Builtins::Type(extension_type(class).expect("checked by RuntimeDef")))
            }
            Export::Function(_) => Value::ModuleFunction(ModuleFunctions::Extension(function_id(module.name(), index))),
        };
        result.set_attr_runtime(name, value, vm);
    }
    result.set_dunder_all(&[], vm);
    vm.heap.allocate(HeapData::Module(Box::new(result)))
}

// A dump stores only the ordinal of the export in this build's static tables.
fn function_id(name: &str, index: usize) -> u32 {
    let mut current = active();
    let mut offset = 0;
    while let Some((parent, key, selection)) = current.change {
        if let Selection::Linked(module) = selection {
            if key == name {
                return u32::try_from(offset + index).expect("native function index fits u32");
            }
            offset += module.exports().len();
        }
        current = parent;
    }
    unreachable!("native function belongs to a registered module")
}

pub(crate) fn function(id: u32) -> (&'static str, &'static str, Export) {
    let mut current = active();
    let mut index = id as usize;
    while let Some((parent, _, selection)) = current.change {
        if let Selection::Linked(module) = selection {
            if let Some(&(name, export)) = module.exports().get(index) {
                return (module.name(), name, export);
            }
            index -= module.exports().len();
        }
        current = parent;
    }
    unreachable!("unknown native function in snapshot")
}

pub(crate) fn call(id: u32, args: ArgValues, vm: &mut VM<'_>) -> RunResult<CallResult> {
    let (_, _, Export::Function(callback)) = function(id) else {
        unreachable!()
    };
    let args = args.into_call_args(vm)?;
    vm.heap.tracker().check_memory_time()?;
    let result = callback(&args);
    drop(args);
    vm.heap.tracker().check_memory_time()?;
    let result = result?;
    result.to_value(vm).map(CallResult::Value).map_err(|error| match error {
        InvalidInputError::Resource(err) => err.into(),
        InvalidInputError::InvalidType(message) => ExcType::type_error(message),
    })
}
