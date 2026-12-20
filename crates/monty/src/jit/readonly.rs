//! Experimental recursive methods with an invariant object and float argument.
//! No VM writes, Python callbacks or allocations during traversal. A miss replays the outer frame.
#![expect(unsafe_code)]
use std::{
    cell::Cell,
    collections::{BTreeMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    mem, ptr,
};

use cranelift_codegen::ir::{
    AbiParam, Block, FuncRef, InstBuilder, MemFlagsData, SigRef, Signature, Value as Ssa,
    condcodes::{FloatCC, IntCC},
    types::{F64, I8, I64},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module, default_libcall_names};
use monty_types::ResourceError;

use crate::{
    bytecode::{Opcode, VM},
    function::{ExactPositionalCall, Function},
    heap::{HeapData, HeapId},
    intern::{FunctionId, Interns, StringId},
    modules::{ModuleFunctions, math::MathFunctions},
    value::Value,
};

const MISS: u64 = u64::MAX;
const INT_ZERO: u64 = f64::NAN.to_bits();
const SITES: usize = 64;

/// A field path rooted at the current receiver or the invariant object argument.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Path {
    arg: bool,
    keys: [Option<StringId>; 2],
}
impl Path {
    fn root(arg: bool) -> Self {
        Self { arg, keys: [None; 2] }
    }
    fn field(mut self, id: StringId) -> Option<Self> {
        *self.keys.iter_mut().find(|k| k.is_none())? = Some(id);
        Some(self)
    }
}
#[derive(Clone, Copy, Debug)]
enum Read {
    Number,
    Truth,
    Length,
    FirstEqualsArg,
    Child,
    OptionalChild,
    Global(u16),
}
#[derive(Clone, Copy, Debug)]
struct Site {
    path: Path,
    read: Read,
}

impl Site {
    /// A recursive call changes only the receiver. Resolve invariant reads once.
    fn invariant(self) -> bool {
        matches!(self.read, Read::Global(_))
            || (self.path.arg && !matches!(self.read, Read::Child | Read::OptionalChild))
    }
}

/// Owns the sole entry point, with no mutable state retained between calls.
pub(crate) struct Kernel {
    module: Option<JITModule>,
    entry: unsafe extern "C" fn(*mut u64, u64, u64) -> u64,
    sites: Vec<Site>,
    sqrt: Option<u16>,
    len: Option<u16>,
    pub(crate) resume: usize,
}
// SAFETY: finalized code only reads immutable metadata and its caller's private state.
// The module is never accessed again except by the exclusive destructor.
unsafe impl Send for Kernel {}
// SAFETY: concurrent invocations have disjoint scratch space and VM borrows.
unsafe impl Sync for Kernel {}
impl Drop for Kernel {
    fn drop(&mut self) {
        if let Some(module) = self.module.take() {
            // SAFETY: no entry pointer escapes the owner, and all calls hold a shared borrow.
            unsafe { module.free_memory() }
        }
    }
}

/// The VM remains immutably borrowed for the entire call. Every handle comes from a live root.
struct View<'a, 'h> {
    vm: &'a VM<'h>,
    sites: &'a [Site],
    arg: HeapId,
    class: HeapId,
    method: StringId,
    method_hash: u64,
    hints: [[Cell<usize>; 2]; SITES],
    checked: [Cell<Option<HeapId>>; 6],
    fuel: Cell<usize>,
}
impl View<'_, '_> {
    /// Only plain classes without user-defined comparison, truth or attribute hooks qualify.
    fn plain(&self, id: HeapId) -> Option<()> {
        let slot = &self.checked[id.index() % self.checked.len()];
        if slot.get() == Some(id) || self.checked.iter().any(|entry| entry.get() == Some(id)) {
            return Some(());
        }
        let HeapData::Class(c) = self.vm.heap.get(id) else {
            return None;
        };
        if !c.data_descriptor_free() || !c.bases().is_empty() || c.namespace().len() > 64 {
            return None;
        }
        for name in ["__getattribute__", "__getattr__", "__bool__", "__len__", "__eq__"] {
            if c.namespace().get_by_str(name, self.vm.heap, self.vm.interns).is_some() {
                return None;
            }
        }
        self.checked
            .iter()
            .find(|entry| entry.get().is_none())
            .unwrap_or(slot)
            .set(Some(id));
        Some(())
    }
    fn read(&self, receiver: HeapId, index: usize) -> Option<u64> {
        let site = self.sites.get(index)?;
        if let Read::Global(i) = site.read {
            return numeric(self.vm.globals.get(usize::from(i))?);
        }
        let heap = &*self.vm.heap;
        let mut id = if site.path.arg { self.arg } else { receiver };
        let mut last = None;
        for (j, key) in site.path.keys.iter().flatten().enumerate() {
            let HeapData::Instance(instance) = heap.get(id) else {
                return None;
            };
            if j != 0 {
                self.plain(instance.class())?;
            }
            let v = instance.attrs().jit_field(*key, &self.hints[index][j])?;
            if let Value::Ref(child) = v {
                id = *child;
            } else if j == 0 && site.path.keys[1].is_some() {
                return None;
            }
            last = Some(v);
        }
        let value = last?;
        match site.read {
            Read::Global(_) => None,
            Read::Number => numeric(value),
            Read::Truth => match value {
                Value::None => Some(0),
                Value::Bool(b) => Some(u64::from(*b)),
                Value::Ref(obj) => {
                    let HeapData::Instance(inst) = heap.get(*obj) else {
                        return None;
                    };
                    self.plain(inst.class())?;
                    Some(1)
                }
                _ => None,
            },
            Read::Length | Read::FirstEqualsArg => {
                let Value::Ref(obj) = value else { return None };
                let HeapData::List(list) = heap.get(*obj) else {
                    return None;
                };
                if matches!(site.read, Read::Length) {
                    return Some(list.items().len() as u64);
                }
                let Value::Ref(first) = list.items().as_slice().first()? else {
                    return None;
                };
                let HeapData::Instance(inst) = heap.get(*first) else {
                    return None;
                };
                self.plain(inst.class())?;
                Some(u64::from(*first == self.arg))
            }
            Read::OptionalChild if matches!(value, Value::None) => Some(0),
            Read::Child | Read::OptionalChild => {
                let Value::Ref(child) = value else { return None };
                let HeapData::Instance(inst) = heap.get(*child) else {
                    return None;
                };
                if inst.class() != self.class
                    || inst
                        .attrs()
                        .get_by_str_hash(
                            self.vm.interns.get_str(self.method),
                            self.method_hash,
                            heap,
                            self.vm.interns,
                        )
                        .is_some()
                {
                    return None;
                }
                let fuel = self.fuel.get().checked_sub(1)?;
                self.fuel.set(fuel);
                if fuel % 64 == 0 {
                    heap.tracker().check_time().ok()?;
                }
                Some(child.index() as u64)
            }
        }
    }
}
fn numeric(v: &Value) -> Option<u64> {
    match v {
        Value::Float(f) if f.is_finite() => Some(f.to_bits()),
        Value::Int(0) => Some(INT_ZERO),
        _ => None,
    }
}

/// Native code supplies a View borrowed for this call and only root or checked child handles.
extern "C" fn read(view: &View<'_, '_>, receiver: usize, index: usize) -> u64 {
    view.read(HeapId::from_index(receiver), index).unwrap_or(MISS)
}
impl Kernel {
    pub(crate) fn run(&self, vm: &VM<'_>, id: FunctionId, args: &[Value], depth: usize) -> Option<[Value; 2]> {
        let [Value::Ref(root), Value::Ref(arg), Value::Float(theta), ..] = args else {
            return None;
        };
        let HeapData::Instance(inst) = vm.heap.get(*root) else {
            return None;
        };
        let class = inst.class();
        let method = vm.interns.get_function(id).name.name_id;
        let mut hasher = DefaultHasher::new();
        vm.interns.get_str(method).hash(&mut hasher);
        let view = View {
            method_hash: hasher.finish(),
            vm,
            sites: &self.sites,
            arg: *arg,
            class,
            method,
            hints: [const { [const { Cell::new(0) }; 2] }; SITES],
            checked: [const { Cell::new(None) }; 6],
            fuel: Cell::new(2048),
        };

        view.plain(class)?;
        let HeapData::Instance(other) = vm.heap.get(*arg) else {
            return None;
        };
        view.plain(other.class())?;
        let HeapData::Class(c) = vm.heap.get(class) else {
            return None;
        };
        let Value::DefFunction(target) = c.lookup(vm.interns.get_str(method), vm.heap, vm.interns)? else {
            return None;
        };
        if *target != id || !theta.is_finite() {
            return None;
        }
        if let Some(slot) = self.len
            && !matches!(vm.globals.get(usize::from(slot)), Some(Value::Undefined))
        {
            return None;
        }
        if let Some(slot) = self.sqrt {
            let Value::Ref(module) = vm.globals.get(usize::from(slot))? else {
                return None;
            };
            let HeapData::Module(module) = vm.heap.get(*module) else {
                return None;
            };
            if !matches!(
                module.peek_attr("sqrt", vm),
                Some(Value::ModuleFunction(ModuleFunctions::Math(MathFunctions::Sqrt)))
            ) {
                return None;
            }
        }
        let room = match vm.heap.tracker().check_recursion_depth(usize::MAX - 1) {
            Err(ResourceError::Recursion { limit, .. }) => limit.saturating_sub(depth).min(32),
            _ => 32,
        };
        let mut words = [0u64; 6 + SITES];
        for (i, site) in self.sites.iter().enumerate() {
            if site.invariant() {
                words[6 + i] = view.read(*root, i)?;
            }
        }
        words[4] = ptr::from_ref(&view).expose_provenance() as u64;
        words[5] = theta.to_bits();
        // SAFETY: compile emits this platform ABI, only accesses checked scratch slots at constant
        // offsets, and passes the View pointer unchanged to read. Neither borrow escapes.
        if unsafe { (self.entry)(words.as_mut_ptr(), root.index() as u64, room as u64) } == 0 {
            return None;
        }
        if super::debug_enabled() {
            eprintln!("recursive success {}", 2049 - view.fuel.get());
        }
        // Integer results are exact and bounded by the arithmetic guards below.
        #[expect(clippy::cast_possible_truncation)]
        let result = |i: usize| {
            if words[i + 1] == 1 {
                Value::Int(f64::from_bits(words[i]) as i64)
            } else {
                Value::Float(f64::from_bits(words[i]))
            }
        };
        Some([result(0), result(2)])
    }
}
pub(crate) fn candidate(f: &Function) -> bool {
    matches!(f.exact_positional_call(), Some(ExactPositionalCall::Sync(3)))
        && f.namespace_size <= 48
        && f.code.bytecode().len() <= 768
        && f.code.bytecode().contains(&(Opcode::CallPreparedAttr as u8))
}

/// A numeric local retains the distinction between an exact small integer and float.
#[derive(Clone, Copy)]
struct Num(Ssa, Ssa);
#[derive(Clone, Copy)]
enum Item {
    Path(Path),
    Global(u16),
    Num(Num),
    Bool(Ssa),
    First(Path),
    Len,
    Sqrt,
    Method(Path),
    Pair(Num, Num),
    Theta,
}

pub(crate) fn compile(f: &Function, interns: &Interns) -> Option<Kernel> {
    if !candidate(f) {
        return None;
    }
    let isa = super::translate::host_isa().ok()?;
    if isa.pointer_type() != I64 {
        return None;
    }
    let mut module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
    let mut ctx = module.make_context();
    let sig = &mut ctx.func.signature;
    sig.params.extend([AbiParam::new(I64); 3]);
    sig.returns.push(AbiParam::new(I64));
    let fid = module.declare_function("recursive", Linkage::Local, sig).ok()?;
    let recur = module.declare_func_in_func(fid, &mut ctx.func);
    let mut bc = FunctionBuilderContext::new();
    let mut fb = FunctionBuilder::new(&mut ctx.func, &mut bc);
    let entry = fb.create_block();
    fb.append_block_params_for_function_params(entry);
    fb.switch_to_block(entry);
    let params = fb.block_params(entry);
    let (scratch, receiver, depth) = (params[0], params[1], params[2]);
    let bail = fb.create_block();
    let mut helper = Signature::new(module.isa().default_call_conv());
    helper.params.extend([AbiParam::new(I64); 3]);
    helper.returns.push(AbiParam::new(I64));
    let helper = fb.import_signature(helper);
    let mut locals = Vec::new();
    let missing = fb.ins().f64const(f64::NAN);
    let no = fb.ins().iconst(I8, 0);
    for _ in 0..f.namespace_size {
        let x = fb.declare_var(F64);
        let t = fb.declare_var(I8);
        fb.def_var(x, missing);
        fb.def_var(t, no);
        locals.push((x, t));
    }
    let mut lower = Lower {
        fb,
        scratch,
        receiver,
        depth,
        bail,
        recur,
        helper,
        locals,
        sites: vec![],
        stack: vec![],
        sqrt: None,
        len: None,
        calls: 0,
        resume: None,
    };
    if lower.body(f, interns).is_none() {
        if super::debug_enabled() {
            eprintln!("plan rejected {}", interns.get_str(f.name.name_id));
        }
        return None;
    }
    let resume = lower.resume?;
    if lower.calls == 0 {
        return None;
    }
    lower.fb.switch_to_block(bail);
    let fail = lower.fb.ins().iconst(I64, 0);
    lower.fb.ins().return_(&[fail]);
    lower.fb.seal_all_blocks();
    let Lower {
        fb,
        sites,
        len,
        sqrt,
        calls,
        ..
    } = lower;
    fb.finalize(module.target_config());
    module.define_function(fid, &mut ctx).ok()?;
    module.finalize_definitions().ok()?;
    let ptr = module.get_finalized_function(fid);
    // SAFETY: the definition above takes a scratch pointer and two 64-bit words and returns
    // one 64-bit word using the host C ABI. The Kernel keeps the executable allocation alive.
    let entry = unsafe { mem::transmute::<*const u8, unsafe extern "C" fn(*mut u64, u64, u64) -> u64>(ptr) };
    if super::debug_enabled() {
        eprintln!("jit: recursive kernel {} reads, {} calls", sites.len(), calls);
    }
    Some(Kernel {
        module: Some(module),
        entry,
        sites,
        len,
        sqrt,
        resume,
    })
}

struct Lower<'a> {
    fb: FunctionBuilder<'a>,
    scratch: Ssa,
    receiver: Ssa,
    depth: Ssa,
    bail: Block,
    recur: FuncRef,
    helper: SigRef,
    locals: Vec<(Variable, Variable)>,
    sites: Vec<Site>,
    stack: Vec<Item>,
    sqrt: Option<u16>,
    len: Option<u16>,
    calls: usize,
    resume: Option<usize>,
}
impl Lower<'_> {
    fn guard(&mut self, failed: Ssa) {
        let next = self.fb.create_block();
        self.fb.ins().brif(failed, self.bail, &[], next, &[]);
        self.fb.switch_to_block(next);
    }
    fn read(&mut self, path: Path, read_kind: Read) -> Option<Ssa> {
        if self.sites.len() >= SITES {
            return None;
        }
        let i = self.sites.len();
        let site = Site { path, read: read_kind };
        self.sites.push(site);
        if site.invariant() {
            return Some(self.fb.ins().load(
                I64,
                MemFlagsData::trusted(),
                self.scratch,
                i32::try_from((6 + i) * 8).ok()?,
            ));
        }
        let idx = self.fb.ins().iconst(I64, i64::try_from(i).ok()?);
        let env = self.fb.ins().load(I64, MemFlagsData::trusted(), self.scratch, 32);
        let addr = self
            .fb
            .ins()
            .iconst(I64, (read as *const ()).expose_provenance().cast_signed() as i64);
        let call = self
            .fb
            .ins()
            .call_indirect(self.helper, addr, &[env, self.receiver, idx]);
        let value = self.fb.inst_results(call)[0];
        let miss = self.fb.ins().icmp_imm_s(IntCC::Equal, value, -1);
        self.guard(miss);
        Some(value)
    }
    fn num(&mut self, item: Item) -> Option<Num> {
        let bits = match item {
            Item::Num(n) => return Some(n),
            Item::Theta => {
                return Some(Num(
                    self.fb.ins().load(F64, MemFlagsData::trusted(), self.scratch, 40),
                    self.fb.ins().iconst(I8, 0),
                ));
            }
            Item::Path(path) => self.read(path, Read::Number)?,
            Item::Global(i) => self.read(Path::root(false), Read::Global(i))?,
            _ => return None,
        };
        let int = self.fb.ins().icmp_imm_s(IntCC::Equal, bits, INT_ZERO.cast_signed());
        let raw = self.fb.ins().bitcast(F64, MemFlagsData::new(), bits);
        let zero = self.fb.ins().f64const(0.0);
        Some(Num(self.fb.ins().select(int, zero, raw), int))
    }
    fn predicate(&mut self, item: Item) -> Option<Ssa> {
        match item {
            Item::Bool(b) => Some(b),
            Item::Path(path) => {
                let b = self.read(path, Read::Truth)?;
                Some(self.fb.ins().ireduce(I8, b))
            }
            _ => None,
        }
    }
    fn binary(&mut self, op: Opcode) -> Option<Item> {
        let rhs = self.stack.pop()?;
        let lhs = self.stack.pop()?;
        if let (Opcode::CompareEq, Item::First(path), Item::Path(arg)) = (op, lhs, rhs) {
            if arg != Path::root(true) {
                return None;
            }
            let b = self.read(path, Read::FirstEqualsArg)?;
            return Some(Item::Bool(self.fb.ins().ireduce(I8, b)));
        }
        let Num(a, at) = self.num(lhs)?;
        let Num(b, bt) = self.num(rhs)?;
        let mut integer = self.fb.ins().band(at, bt);
        let value = match op {
            Opcode::BinaryAdd | Opcode::InplaceAdd => self.fb.ins().fadd(a, b),
            Opcode::BinarySub => self.fb.ins().fsub(a, b),
            Opcode::BinaryMul => self.fb.ins().fmul(a, b),
            Opcode::BinaryDiv => {
                let zero = self.fb.ins().f64const(0.0);
                let fail = self.fb.ins().fcmp(FloatCC::Equal, b, zero);
                self.guard(fail);
                integer = self.fb.ins().iconst(I8, 0);
                self.fb.ins().fdiv(a, b)
            }
            Opcode::CompareEq => return Some(Item::Bool(self.fb.ins().fcmp(FloatCC::Equal, a, b))),
            Opcode::CompareLt => return Some(Item::Bool(self.fb.ins().fcmp(FloatCC::LessThan, a, b))),
            _ => return None,
        };
        // Only keep integer results in the exact part of the f64 range.
        let abs = self.fb.ins().fabs(value);
        let limit = self.fb.ins().f64const(4_503_599_627_370_496.0);
        let big = self.fb.ins().fcmp(FloatCC::GreaterThanOrEqual, abs, limit);
        let miss = self.fb.ins().band(integer, big);
        self.guard(miss);
        let value = if op == Opcode::BinaryMul {
            let zero = self.fb.ins().f64const(0.0);
            let normalized = self.fb.ins().fadd(value, zero);
            self.fb.ins().select(integer, normalized, value)
        } else {
            value
        };
        Some(Item::Num(Num(value, integer)))
    }
    fn recurse(&mut self, child: Ssa) -> Item {
        self.calls += 1;

        let exhausted = self.fb.ins().icmp_imm_s(IntCC::Equal, self.depth, 0);
        self.guard(exhausted);
        let next = self.fb.ins().iadd_imm_s(self.depth, -1);
        let call = self.fb.ins().call(self.recur, &[self.scratch, child, next]);
        let status = self.fb.inst_results(call)[0];
        let failed = self.fb.ins().icmp_imm_s(IntCC::Equal, status, 0);
        self.guard(failed);
        let mut load = |offset: i32| {
            Num(
                self.fb.ins().load(F64, MemFlagsData::trusted(), self.scratch, offset),
                {
                    let tag = self
                        .fb
                        .ins()
                        .load(I64, MemFlagsData::trusted(), self.scratch, offset + 8);
                    self.fb.ins().ireduce(I8, tag)
                },
            )
        };
        Item::Pair(load(0), load(16))
    }

    /// Only forward branches with empty stack joins are admitted. A short-circuit branch
    /// can skip a following conditional when its outcome is already known.
    fn body(&mut self, function: &Function, interns: &Interns) -> Option<()> {
        let bytes = function.code.bytecode();
        let mut blocks = BTreeMap::new();
        let mut ip = 0usize;
        let mut ended = false;
        // A successful truth test on an optional recursive receiver can also check
        // method identity. Only its immediate fallthrough may reuse that handle.
        let mut guarded_child: Option<(Path, Ssa)> = None;
        while ip < bytes.len() {
            if let Some(block) = blocks.remove(&ip) {
                guarded_child = None;
                if !self.stack.is_empty() {
                    return None;
                }
                if !ended {
                    self.fb.ins().jump(block, &[]);
                }
                self.fb.switch_to_block(block);
                ended = false;
            }
            if ended {
                return None;
            }
            let start = ip;
            let op = Opcode::from_repr(bytes[ip])?;
            ip += 1;
            let u16_at = |pos: usize| Some(u16::from_le_bytes([*bytes.get(pos)?, *bytes.get(pos + 1)?]));
            let word = || u16_at(start + 1);
            let item = match op {
                Opcode::LoadLocal0 => Item::Path(Path::root(false)),
                Opcode::LoadLocal1 => Item::Path(Path::root(true)),
                Opcode::LoadLocal2 => Item::Theta,
                Opcode::LoadLocal3 | Opcode::LoadLocal => {
                    let i = if op == Opcode::LoadLocal3 {
                        3
                    } else {
                        ip += 1;
                        usize::from(*bytes.get(ip - 1)?)
                    };
                    if i < 3 {
                        return None;
                    }
                    let (x, t) = *self.locals.get(i)?;
                    let val = self.fb.use_var(x);
                    let bad = self.fb.ins().fcmp(FloatCC::Unordered, val, val);
                    self.guard(bad);
                    Item::Num(Num(val, self.fb.use_var(t)))
                }
                Opcode::StoreLocal => {
                    let i = usize::from(*bytes.get(ip)?);
                    ip += 1;
                    if i < 3 {
                        return None;
                    }
                    let item = self.stack.pop()?;
                    let Num(v, t) = self.num(item)?;
                    let (x, tag) = *self.locals.get(i)?;
                    self.fb.def_var(x, v);
                    self.fb.def_var(tag, t);
                    continue;
                }
                Opcode::LoadSmallInt => {
                    let i = bytes.get(ip)?.cast_signed();
                    ip += 1;
                    Item::Num(Num(self.fb.ins().f64const(f64::from(i)), self.fb.ins().iconst(I8, 1)))
                }
                Opcode::LoadGlobal => {
                    ip += 2;
                    Item::Global(word()?)
                }
                Opcode::LoadGlobalCallable => {
                    if interns.get_str(StringId::from_index(u16_at(ip + 2)?)) != "len" {
                        return None;
                    }
                    let slot = word()?;
                    if self.len.replace(slot).is_some_and(|s| s != slot) {
                        return None;
                    }
                    ip += 4;
                    Item::Len
                }
                Opcode::LoadAttr => {
                    let Item::Path(path) = self.stack.pop()? else {
                        return None;
                    };
                    let key = StringId::from_index(word()?);
                    ip += 2;
                    if interns.get_str(key).starts_with("__") {
                        return None;
                    }
                    Item::Path(path.field(key)?)
                }
                Opcode::CallFunction => {
                    if *bytes.get(ip)? != 1 {
                        return None;
                    }
                    ip += 1;
                    let Item::Path(path) = self.stack.pop()? else {
                        return None;
                    };
                    let Item::Len = self.stack.pop()? else { return None };
                    let n = self.read(path, Read::Length)?;
                    Item::Num(Num(self.fb.ins().fcvt_from_uint(F64, n), self.fb.ins().iconst(I8, 1)))
                }
                Opcode::BinarySubscr => {
                    let Item::Num(Num(i, t)) = self.stack.pop()? else {
                        return None;
                    };
                    let zero = self.fb.ins().f64const(0.0);
                    let eq = self.fb.ins().fcmp(FloatCC::Equal, i, zero);
                    let ok = self.fb.ins().band(eq, t);
                    let bad = self.fb.ins().icmp_imm_s(IntCC::Equal, ok, 0);
                    self.guard(bad);
                    let Item::Path(p) = self.stack.pop()? else { return None };
                    Item::First(p)
                }
                Opcode::PrepareCallAttr => {
                    let key = StringId::from_index(word()?);
                    ip += 2;
                    match self.stack.pop()? {
                        Item::Global(i) if interns.get_str(key) == "sqrt" => {
                            if self.sqrt.replace(i).is_some_and(|s| s != i) {
                                return None;
                            }
                            Item::Sqrt
                        }
                        Item::Path(path) if key == function.name.name_id => Item::Method(path),
                        _ => return None,
                    }
                }
                Opcode::CallPreparedAttr => {
                    if *bytes.get(ip + 3)? != 0 {
                        return None;
                    }
                    let count = *bytes.get(ip + 2)?;
                    ip += 4;
                    match count {
                        1 => {
                            let a = self.stack.pop()?;
                            let Item::Sqrt = self.stack.pop()? else { return None };
                            let Num(x, _) = self.num(a)?;
                            let zero = self.fb.ins().f64const(0.0);
                            let neg = self.fb.ins().fcmp(FloatCC::LessThan, x, zero);
                            self.guard(neg);
                            Item::Num(Num(self.fb.ins().sqrt(x), self.fb.ins().iconst(I8, 0)))
                        }
                        2 => {
                            let Item::Theta = self.stack.pop()? else { return None };
                            let Item::Path(arg) = self.stack.pop()? else {
                                return None;
                            };
                            if arg != Path::root(true) {
                                return None;
                            }
                            let Item::Method(path) = self.stack.pop()? else {
                                return None;
                            };
                            let child = match guarded_child.take() {
                                Some((checked, child)) if checked == path => child,
                                _ => self.read(path, Read::Child)?,
                            };
                            self.recurse(child)
                        }
                        _ => return None,
                    }
                }
                Opcode::BinaryMul
                | Opcode::BinaryAdd
                | Opcode::InplaceAdd
                | Opcode::BinarySub
                | Opcode::BinaryDiv
                | Opcode::CompareLt
                | Opcode::CompareEq => self.binary(op)?,
                Opcode::ToBool | Opcode::UnaryNot => {
                    let a = self.stack.pop()?;
                    let b = if let Item::Path(path) = a
                        && op == Opcode::ToBool
                        && !path.arg
                        && bytes.get(ip) == Some(&(Opcode::JumpIfFalse as u8))
                        && bytes.get(ip + 3) == Some(&(Opcode::LoadLocal0 as u8))
                        && bytes.get(ip + 4) == Some(&(Opcode::LoadAttr as u8))
                        && path.keys == [Some(StringId::from_index(u16_at(ip + 5)?)), None]
                        && bytes.get(ip + 7) == Some(&(Opcode::PrepareCallAttr as u8))
                        && StringId::from_index(u16_at(ip + 8)?) == function.name.name_id
                    {
                        let child = self.read(path, Read::OptionalChild)?;
                        guarded_child = Some((path, child));
                        self.fb.ins().icmp_imm_s(IntCC::NotEqual, child, 0)
                    } else {
                        self.predicate(a)?
                    };
                    Item::Bool(if op == Opcode::UnaryNot {
                        self.fb.ins().bxor_imm_s(b, 1)
                    } else {
                        b
                    })
                }
                Opcode::JumpIfTrue | Opcode::JumpIfFalse | Opcode::JumpIfTrueOrPop | Opcode::JumpIfFalseOrPop => {
                    let Item::Bool(b) = self.stack.pop()? else { return None };
                    if !self.stack.is_empty() {
                        return None;
                    }
                    let yes = matches!(op, Opcode::JumpIfTrue | Opcode::JumpIfTrueOrPop);
                    ip += 2;
                    let mut target = ip + usize::from(word()?);
                    if matches!(op, Opcode::JumpIfTrueOrPop | Opcode::JumpIfFalseOrPop) {
                        let branch = Opcode::from_repr(*bytes.get(target)?)?;
                        if !matches!(branch, Opcode::JumpIfTrue | Opcode::JumpIfFalse) {
                            return None;
                        }
                        let offset = usize::from(u16_at(target + 1)?);
                        target += 3;
                        if yes == (branch == Opcode::JumpIfTrue) {
                            target += offset;
                        }
                    }
                    if target >= bytes.len() {
                        return None;
                    }
                    let taken = *blocks.entry(target).or_insert_with(|| self.fb.create_block());
                    if op != Opcode::JumpIfFalse {
                        guarded_child = None;
                    }
                    let next = self.fb.create_block();
                    let (on_true, on_false) = if yes { (taken, next) } else { (next, taken) };
                    self.fb.ins().brif(b, on_true, &[], on_false, &[]);
                    self.fb.switch_to_block(next);
                    continue;
                }
                Opcode::BuildTuple => {
                    if word()? != 2 {
                        return None;
                    }
                    ip += 2;
                    let b = self.stack.pop()?;
                    let a = self.stack.pop()?;
                    Item::Pair(self.num(a)?, self.num(b)?)
                }
                Opcode::UnpackSequence => {
                    if *bytes.get(ip)? != 2 {
                        return None;
                    }
                    ip += 1;
                    let Item::Pair(a, b) = self.stack.pop()? else {
                        return None;
                    };
                    self.stack.push(Item::Num(b));
                    Item::Num(a)
                }
                Opcode::ReturnValue => {
                    let Item::Pair(a, b) = self.stack.pop()? else {
                        return None;
                    };
                    if !self.stack.is_empty() {
                        return None;
                    }
                    for (i, Num(x, t)) in [(0, a), (16, b)] {
                        self.fb.ins().store(MemFlagsData::trusted(), x, self.scratch, i);
                        let flag = self.fb.ins().uextend(I64, t);
                        self.fb.ins().store(MemFlagsData::trusted(), flag, self.scratch, i + 8);
                    }
                    let ok = self.fb.ins().iconst(I64, 1);
                    self.fb.ins().return_(&[ok]);
                    self.resume = Some(start);
                    ended = true;
                    continue;
                }
                _ => return None,
            };
            self.stack.push(item);
        }
        (ended && blocks.is_empty()).then_some(())
    }
}
