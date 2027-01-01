use std::{
    borrow::Cow,
    cell::OnceCell,
    fmt::{self, Write},
};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{
        MapAccess, SeqAccess, Visitor,
        value::{MapAccessDeserializer, SeqAccessDeserializer},
    },
};
use serde_bytes::{ByteBuf, Bytes};

use crate::{
    args::Signature,
    bytecode::{Code, VM},
    expressions::Identifier,
    heap::{HeapData, HeapId},
    intern::{FunctionId, Interns, StaticStrings, StringId},
    namespace::NamespaceId,
    parse::CodeRange,
    value::Value,
};

/// How an exact positional call can bypass argument binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExactPositionalCall {
    /// Arguments can remain on the VM stack as synchronous frame locals.
    Sync(usize),
    /// Arguments can move directly from the VM stack into a coroutine namespace.
    Async(usize),
}

/// Import target recorded without executing the resolver.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct LazyImportSpec {
    /// Full path, including leading dots for a relative import.
    pub module: StringId,
    pub attribute: Option<StringId>,
    /// An unaliased dotted import binds only the root; each child is looked up separately.
    pub binds_root: bool,
}

/// A defined function once compiled and ready for execution.
///
/// Contains compiled code, parameter metadata and closure layout.
/// Committed functions have stable addresses in `Interns` and are referenced by `FunctionId`.
///
/// # Namespace Layout
///
/// Parameters occupy slots `0..signature.param_count()` (see `Signature`).
/// Cell variables, captured free variables, and ordinary locals follow, but
/// their slots are **explicit** (carried in `cell_var_slots` / `free_var_slots`)
/// rather than positional: a transitively captured (pass-through) free variable
/// is discovered late during preparation and is assigned a slot in the locals
/// region, so the old contiguous `[params][cells][free][locals]` invariant no
/// longer holds. Each cell/free slot is therefore placed individually at frame
/// setup (see `install_closure_cells`).
///
/// # Closure Support
///
/// - `free_var_enclosing_slots[i]`: legacy compiler record of the enclosing
///   slot for captured cell `i`; runtime closure creation uses bytecode.
/// - `free_var_slots[i]`: slot in *this* frame where that captured cell is
///   installed at call time (parallel to `free_var_enclosing_slots`).
/// - `cell_var_slots[i]`: slot in this frame for an owned cell (a local captured
///   by a nested function); a fresh cell is created there at call time.
// Keep the derived map codec for ordinary functions and older lazy resolvers.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub(crate) struct Function {
    /// The function name (used for error messages and repr).
    #[serde(rename = "N")]
    pub name: Identifier,
    /// The function signature.
    #[serde(rename = "S")]
    pub signature: Signature,
    /// Size of the initial namespace (number of local variable slots).
    #[serde(rename = "Z")]
    pub namespace_size: usize,
    /// Legacy compiler record of enclosing slots; closure creation uses bytecode.
    #[serde(rename = "E")]
    pub free_var_enclosing_slots: Vec<NamespaceId>,
    /// This frame's slots that receive the captured free-var cells, parallel to
    /// [`Self::free_var_enclosing_slots`]. Explicit (not positional) so
    /// late-allocated pass-through slots land correctly.
    #[serde(rename = "F")]
    pub free_var_slots: Vec<NamespaceId>,
    /// This frame's slots for owned cell variables (locals captured by nested
    /// functions); a fresh cell is created for each at call time. Parallel to
    /// [`Self::cell_param_indices`].
    #[serde(rename = "C")]
    pub cell_var_slots: Vec<NamespaceId>,
    /// Maps each cell variable (parallel to [`Self::cell_var_slots`]) to its
    /// parameter index when the cell is for a captured parameter, so the bound
    /// value can be copied in; `None` means the cell starts `Undefined`.
    #[serde(rename = "P")]
    pub cell_param_indices: Vec<Option<usize>>,
    /// Number of default parameter values.
    ///
    /// At function definition time, this many default values are evaluated and stored
    /// in a separate defaults array. The signature indicates how these map to parameters.
    #[serde(rename = "D")]
    pub defaults_count: usize,
    /// Whether this is an async function (`async def`).
    ///
    /// When true, calling this function creates a `Coroutine` object instead of
    /// immediately pushing a frame. The coroutine captures the bound arguments
    /// and starts execution only when awaited.
    #[serde(rename = "A")]
    pub is_async: bool,
    /// Whether the body yields: calling it binds the arguments into a `Generator`
    /// whose frame runs only when advanced. Never set together with `is_async`.
    #[serde(rename = "Y", default)]
    pub is_generator: bool,
    /// Cached binder-free call plan, derived from the fields above and cached
    /// via [`Self::exact_positional_call`].
    ///
    /// Never serialized: a function loaded from a REPL dump starts with this
    /// empty and derives it fresh on first call, so staleness with respect to
    /// an older binary's derivation logic is structurally impossible rather
    /// than merely checked.
    #[serde(skip)]
    exact_positional_call: OnceCell<Option<ExactPositionalCall>>,
    /// The compiled `__annotate__(format)` of an annotated `def` (PEP 649), run
    /// for `f.__annotations__` and `typing.get_type_hints()`; `None` when unannotated.
    #[serde(rename = "T", default, skip_serializing_if = "Option::is_none")]
    pub annotate: Option<FunctionId>,
    /// What precedes the name in its `__qualname__` (`C.`, `f.<locals>.`), shared by every function
    /// defined in the same scope; `None` when the qualname is the bare name.
    #[serde(rename = "Q", default, skip_serializing_if = "Option::is_none")]
    pub qualname_prefix: Option<StringId>,
    /// `__doc__`: the cleaned docstring, `None` without one (or from a dump that predates it).
    #[serde(rename = "O", default, skip_serializing_if = "Option::is_none")]
    pub doc: Option<StringId>,
    #[serde(rename = "L", default, skip_serializing_if = "Option::is_none")]
    pub lazy_import: Option<Box<LazyImportSpec>>,
    /// Compiled body borrowed by active frames, which track body-relative instruction offsets.
    #[serde(rename = "B")]
    pub code: Code,
}

impl Function {
    /// Create a new compiled function.
    ///
    /// This is typically called by the bytecode compiler after compiling a `PreparedFunctionDef`.
    ///
    /// # Arguments
    /// * `name` - The function name identifier
    /// * `signature` - The function signature with parameter names and defaults
    /// * `namespace_size` - Number of local variable slots needed
    /// * `free_var_enclosing_slots` - Enclosing-frame slots for captured cells
    /// * `free_var_slots` - This frame's slots receiving the captured cells
    /// * `cell_var_slots` - This frame's slots for owned cells
    /// * `cell_param_indices` - Maps each owned cell to a parameter index, if any
    /// * `defaults_count` - Number of default parameter values
    /// * `is_async` - Whether this is an async function
    /// * `code` - The compiled bytecode for the function body
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        name: Identifier,
        signature: Signature,
        namespace_size: usize,
        free_var_enclosing_slots: Vec<NamespaceId>,
        free_var_slots: Vec<NamespaceId>,
        cell_var_slots: Vec<NamespaceId>,
        cell_param_indices: Vec<Option<usize>>,
        defaults_count: usize,
        is_async: bool,
        code: Code,
    ) -> Self {
        Self {
            name,
            signature,
            namespace_size,
            free_var_enclosing_slots,
            free_var_slots,
            cell_var_slots,
            cell_param_indices,
            defaults_count,
            is_async,
            is_generator: false,
            exact_positional_call: OnceCell::new(),
            annotate: None,
            qualname_prefix: None,
            doc: None,
            lazy_import: None,
            code,
        }
    }

    /// The compiler and dump loader give lazy resolvers the same empty call signature and frame layout.
    pub(crate) fn lazy_resolver(name: Identifier, spec: LazyImportSpec, code: Code) -> Self {
        let mut function = Self::new(
            name,
            Signature::default(),
            0,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            0,
            false,
            code,
        );
        function.lazy_import = Some(Box::new(spec));
        function
    }

    /// Marks the function as a generator, so a call creates a `Generator`.
    #[must_use]
    pub fn with_generator(mut self, is_generator: bool) -> Self {
        self.is_generator = is_generator;
        self
    }

    /// Attaches the compiled `__annotate__` function.
    #[must_use]
    pub fn with_annotate(mut self, annotate: Option<FunctionId>) -> Self {
        self.annotate = annotate;
        self
    }

    /// Attaches the parsed `__qualname__` prefix; `None` means the qualname is the name.
    #[must_use]
    pub fn with_qualname_prefix(mut self, prefix: Option<StringId>) -> Self {
        self.qualname_prefix = prefix;
        self
    }

    /// Attaches the cleaned docstring.
    #[must_use]
    pub fn with_doc(mut self, doc: Option<StringId>) -> Self {
        self.doc = doc;
        self
    }

    /// The `__qualname__`, which `repr()` shows, built only when read.
    pub(crate) fn qualname(&self) -> Qualname {
        Qualname {
            prefix: self.qualname_prefix,
            name: self.name.name_id,
        }
    }

    /// Returns the binder-free call plan for this function, deriving and
    /// caching it on first use.
    pub(crate) fn exact_positional_call(&self) -> Option<ExactPositionalCall> {
        *self
            .exact_positional_call
            .get_or_init(|| self.derive_exact_positional_call())
    }

    /// Derives the binder-free call plan from authoritative function metadata.
    fn derive_exact_positional_call(&self) -> Option<ExactPositionalCall> {
        // A generator call never pushes a frame, so it takes the ordinary binding path.
        if !self.is_generator && self.cell_var_slots.is_empty() && self.free_var_slots.is_empty() {
            self.signature.exact_positional_count().map(|count| {
                if self.is_async {
                    ExactPositionalCall::Async(count)
                } else {
                    ExactPositionalCall::Sync(count)
                }
            })
        } else {
            None
        }
    }

    /// Writes the Python repr() string for this function to a formatter, as
    /// CPython does: `<function qualname at 0x...>`, with the name unquoted.
    pub fn py_repr_fmt<W: Write>(&self, f: &mut W, interns: &Interns, py_id: impl fmt::LowerHex) -> fmt::Result {
        write!(f, "<function {} at 0x{:x}>", self.qualname().render(interns), py_id)
    }
}

/// A function's `__qualname__` as its shared scope prefix and its own name, so that error
/// paths can carry it cheaply and build the string only when they report it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Qualname {
    pub prefix: Option<StringId>,
    pub name: StringId,
}

impl Qualname {
    /// The `__qualname__` text.
    pub fn render(self, interns: &Interns) -> Cow<'_, str> {
        let name = interns.get_str(self.name);
        match self.prefix {
            None => Cow::Borrowed(name),
            Some(prefix) => Cow::Owned(format!("{}{name}", interns.get_str(prefix))),
        }
    }
}

/// How CPython's call errors name the `def` or `lambda` `func_id` (`_PyObject_FunctionStr`):
/// `module.qualname`, or the bare `__qualname__` when `__module__` is not a string or is `'builtins'`.
pub(crate) fn display_name(func_id: FunctionId, globals: Option<HeapId>, vm: &VM<'_>) -> String {
    let qualname = vm.interns.get_function(func_id).qualname().render(vm.interns);
    let module = match globals.map(|globals| vm.heap.get(globals)) {
        Some(HeapData::Dict(dict)) => match dict.get_by_str("__name__", vm.heap, vm.interns) {
            Some(Value::InternString(id)) => Some(vm.interns.get_str(*id)),
            Some(Value::InlineString(text)) => Some(text.as_str()),
            Some(Value::Ref(id)) => match vm.heap.get(*id) {
                HeapData::Str(text) => Some(text.as_str()),
                _ => None,
            },
            _ => None,
        },
        _ => Some("__main__"),
    };
    match module {
        Some(module) if module != "builtins" => format!("{module}.{qualname}"),
        _ => qualname.into_owned(),
    }
}

/// `__name__`, `__qualname__`, `__doc__` or `__module__` of the `def` or `lambda` `func_id`,
/// `None` for any other attribute.
///
/// `__module__` is the `__name__` of the globals dict the function was made under (`None`
/// if it has none, as in CPython), or `'__main__'` for module code without one.
pub(crate) fn metadata_attr(func_id: FunctionId, globals: Option<HeapId>, attr: &str, vm: &VM<'_>) -> Option<Value> {
    let function = vm.interns.get_function(func_id);
    match attr {
        "__name__" => Some(Value::InternString(function.name.name_id)),
        "__qualname__" => Some(match function.qualname_prefix {
            None => Value::InternString(function.name.name_id),
            Some(_) => Value::from_str(&*function.qualname().render(vm.interns), vm.heap),
        }),
        "__doc__" => Some(function.doc.map_or(Value::None, Value::InternString)),
        "__module__" => Some(match globals.map(|globals| vm.heap.get(globals)) {
            Some(HeapData::Dict(dict)) => dict
                .get_by_str("__name__", vm.heap, vm.interns)
                .map_or(Value::None, |name| name.clone_with_heap(vm.heap)),
            _ => Value::InternString(vm.interns.intern_static(StaticStrings::DunderMain)),
        }),
        _ => None,
    }
}

/// Keep the exact instructions because dotted imports carry additional string IDs and
/// a suspended resolver may have a live instruction offset. The binding holds the sole
/// source location. Bytecode is borrowed on write and owned on read.
struct DumpedResolver<B> {
    binding: Identifier,
    module: StringId,
    attribute: Option<StringId>,
    binds_root: bool,
    future_annotations: bool,
    bytecode: B,
}

// A tuple distinguishes resolvers from full function maps. Its first three elements
// group the binding, source range and import target in the original dump order.
impl<B: Serialize> Serialize for DumpedResolver<B> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let binding = self.binding;
        let position = binding.position;
        (
            (binding.name_id, binding.namespace_id(), binding.scope),
            (position.filename, position.start_byte, position.end_byte),
            (self.module, self.attribute, self.binds_root),
            self.future_annotations,
            &self.bytecode,
        )
            .serialize(serializer)
    }
}

impl<'de, B: Deserialize<'de>> Deserialize<'de> for DumpedResolver<B> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (
            (name, slot, scope),
            (filename, start_byte, end_byte),
            (module, attribute, binds_root),
            future_annotations,
            bytecode,
        ) = Deserialize::deserialize(deserializer)?;
        let position = CodeRange {
            filename,
            start_byte,
            end_byte,
        };
        Ok(Self {
            binding: Identifier::new_with_scope(name, position, slot, scope),
            module,
            attribute,
            binds_root,
            future_annotations,
            bytecode,
        })
    }
}

impl Serialize for Function {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(spec) = &self.lazy_import {
            DumpedResolver {
                binding: self.name,
                module: spec.module,
                attribute: spec.attribute,
                binds_root: spec.binds_root,
                future_annotations: self.code.future_annotations(),
                bytecode: Bytes::new(self.code.bytecode()),
            }
            .serialize(serializer)
        } else {
            Self::serialize(self, serializer)
        }
    }
}

impl<'de> Deserialize<'de> for Function {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(FunctionVisitor)
    }
}

/// Dispatch on the CBOR shape without buffering the body of ordinary functions.
struct FunctionVisitor;

impl<'de> Visitor<'de> for FunctionVisitor {
    type Value = Function;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a function map or lazy import resolver")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Function, A::Error> {
        Function::deserialize(MapAccessDeserializer::new(map))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Function, A::Error> {
        let resolver = DumpedResolver::<ByteBuf>::deserialize(SeqAccessDeserializer::new(seq))?;
        let spec = LazyImportSpec {
            module: resolver.module,
            attribute: resolver.attribute,
            binds_root: resolver.binds_root,
        };
        let code = Code::lazy_resolver(
            resolver.bytecode.into_vec(),
            resolver.binding.position,
            resolver.future_annotations,
        );
        Ok(Function::lazy_resolver(resolver.binding, spec, code))
    }
}
