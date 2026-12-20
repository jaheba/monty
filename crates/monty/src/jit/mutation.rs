//! Guarded numeric stores in leaf methods and terminal range loops.
//! Resolve all addresses before execution. Only numeric slots may change, so the
//! object graph stays fixed. Store results in scratch until the entire call succeeds.
use std::cell::Cell;

use smallvec::SmallVec;

use crate::{
    bytecode::{Opcode, VM},
    function::Function,
    heap::{HeapData, HeapId, HeapReadOutput},
    intern::{FunctionId, Interns, StringId},
    value::Value,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Index(HeapId, usize),
    Field(HeapId, usize),
}

/// A path is rooted at a local or at the item of a sequence loop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Field(StringId),
    Item(u8, u8),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Path {
    root: u8,
    steps: [Option<Step>; 4],
}
impl Path {
    fn new(root: u8) -> Self {
        Self { root, steps: [None; 4] }
    }
    fn then(mut self, step: Step) -> Option<Self> {
        *self.steps.iter_mut().find(|s| s.is_none())? = Some(step);
        Some(self)
    }
}
#[derive(Clone, Copy)]
enum Expr {
    Callable(u16),
    Path(Path),
    Reg(usize),
    Index(u8),
    Float(f64),
}
#[derive(Clone, Copy, Debug)]
enum Op {
    Call(usize, [usize; 4]),
    Read(usize),
    Copy(usize),
    Constant(f64),
    IntZero,
    Add(usize, usize),
    Sub(usize, usize),
    Mul(usize, usize),
    Div(usize, usize),
    Pow(usize, usize),
    Positive(usize),
    Store(usize, usize),
}

/// Operations are in source order. Each read snapshots the current value,
/// including any previous write to an alias in this invocation.
#[derive(Default)]
struct Body {
    sequence: Option<u8>,
    stores: Vec<usize>,
    paths: Vec<Path>,
    ops: Vec<Op>,
    unpack: Vec<(Path, u8)>,
}
impl Body {
    fn slot(&mut self, path: Path) -> usize {
        self.paths.iter().position(|p| *p == path).unwrap_or_else(|| {
            self.paths.push(path);
            self.paths.len() - 1
        })
    }
    fn emit(&mut self, op: Op) -> Expr {
        self.ops.push(op);
        Expr::Reg(self.ops.len() - 1)
    }
    fn load(&mut self, x: Expr) -> Expr {
        match x {
            Expr::Path(path) => {
                let i = self.slot(path);
                self.emit(Op::Read(i))
            }
            x => x,
        }
    }
    fn reg(&mut self, x: Expr) -> Option<usize> {
        match self.load(x) {
            Expr::Reg(i) => Some(i),
            Expr::Index(0) => {
                self.emit(Op::IntZero);
                Some(self.ops.len() - 1)
            }
            Expr::Float(v) => {
                self.emit(Op::Constant(v));
                Some(self.ops.len() - 1)
            }
            _ => None,
        }
    }
}

pub(crate) struct Plan {
    native: OnceLock<Option<Artifact>>,
    range: Option<(u16, u8)>,
    bodies: Vec<Body>,
    calls: Vec<(u16, usize)>,
    pub(crate) resume: usize,
}
struct Parser<'a> {
    f: &'a Function,
    calls: Vec<(u16, usize)>,
    interns: &'a Interns,
    ip: usize,
    assigned: [bool; 64],
    inputs: [bool; 64],
}
impl Parser<'_> {
    fn bytes(&self) -> &[u8] {
        self.f.code.bytecode()
    }
    fn byte(&mut self) -> Option<u8> {
        let x = *self.bytes().get(self.ip)?;
        self.ip += 1;
        Some(x)
    }
    fn word(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes([self.byte()?, self.byte()?]))
    }
    fn op(&mut self) -> Option<Opcode> {
        Opcode::from_repr(self.byte()?)
    }
    fn take(&mut self, op: Opcode) -> Option<()> {
        (self.op()? == op).then_some(())
    }
    fn local(&mut self, op: Opcode) -> Option<u8> {
        let i = match op {
            Opcode::LoadLocal0 => 0,
            Opcode::LoadLocal1 => 1,
            Opcode::LoadLocal2 => 2,
            Opcode::LoadLocal3 => 3,
            Opcode::LoadLocal => self.byte()?,
            _ => return None,
        };
        (usize::from(i) < self.f.namespace_size).then_some(i)
    }
    fn input(&mut self, i: u8) -> Option<()> {
        if *self.assigned.get(usize::from(i))? {
            return None;
        }
        self.inputs[usize::from(i)] = true;
        Some(())
    }
    fn assign(&mut self) -> Option<usize> {
        let i = usize::from(self.byte()?);
        if *self.inputs.get(i)? {
            return None;
        }
        self.assigned[i] = true;
        Some(i)
    }
    fn header(&mut self) -> Option<(usize, usize)> {
        self.take(Opcode::TryNative)?;
        self.word()?;
        let head = self.ip;
        self.take(Opcode::ForIter)?;
        let len = usize::from(self.word()?);
        Some((head, self.ip + len))
    }
    fn close(&mut self, head: usize, end: usize) -> Option<()> {
        self.take(Opcode::Jump)?;
        let off = self.word()?.cast_signed();
        let target = self.ip.checked_add_signed(isize::from(off))?;
        (self.ip == end && (target == head || target + 3 == head)).then_some(())
    }
    fn key(&mut self) -> Option<StringId> {
        let key = StringId::from_index(self.word()?);
        (!self.interns.get_str(key).starts_with("__")).then_some(key)
    }
    fn body(&mut self, sequence: Option<u8>, end: usize) -> Option<Body> {
        use Opcode as O;
        let mut b = Body {
            sequence,
            ..Body::default()
        };
        let mut stack = vec![];
        let mut locals = [None; 64];
        if sequence.is_some() {
            stack.push(Expr::Path(Path::new(u8::MAX)));
        }
        while self.ip < end {
            let op = self.op()?;
            let x = match op {
                O::LoadLocal0 | O::LoadLocal1 | O::LoadLocal2 | O::LoadLocal3 | O::LoadLocal => {
                    let i = self.local(op)?;
                    if let Some(x) = locals[usize::from(i)] {
                        x
                    } else {
                        self.input(i)?;
                        Expr::Path(Path::new(i))
                    }
                }
                O::LoadGlobalCallable => {
                    let slot = self.word()?;
                    self.word()?; // Only an actual global definition can pass the call guard.
                    Expr::Callable(slot)
                }
                O::CallFunction => {
                    let count = usize::from(self.byte()?);
                    if !(1..=4).contains(&count) || self.calls.len() >= 8 {
                        return None;
                    }
                    let mut args = [0; 4];
                    for arg in args[..count].iter_mut().rev() {
                        *arg = b.reg(stack.pop()?)?;
                    }
                    let Expr::Callable(slot) = stack.pop()? else {
                        return None;
                    };
                    let index = self.calls.len();
                    self.calls.push((slot, count));
                    b.emit(Op::Call(index, args))
                }
                O::StoreLocal => {
                    let i = self.assign()?;
                    let x = stack.pop()?;
                    if let Expr::Path(p) = x
                        && (p.root != u8::MAX || !b.ops.is_empty())
                    {
                        return None;
                    }
                    locals[i] = Some(x);
                    continue;
                }
                O::UnpackSequence if sequence.is_some() => {
                    let Expr::Path(path) = stack.pop()? else { return None };
                    let n = self.byte()?;
                    if n == 0 || n > 12 || b.ops.iter().any(|op| matches!(op, Op::Store(..))) {
                        return None;
                    }
                    b.unpack.push((path, n));
                    for i in (0..n).rev() {
                        stack.push(Expr::Path(path.then(Step::Item(i, n))?));
                    }
                    continue;
                }
                O::LoadSmallInt => Expr::Index(self.byte()?.cast_signed().try_into().ok()?),
                O::LoadConst => {
                    let Value::Float(v) = self.f.code.constant(self.word()?) else {
                        return None;
                    };
                    Expr::Float(*v)
                }
                O::UnaryNeg => {
                    let Expr::Float(v) = stack.pop()? else { return None };
                    Expr::Float(-v)
                }
                O::Dup => *stack.last()?,
                O::Dup2 => {
                    let n = stack.len().checked_sub(2)?;
                    stack.extend_from_within(n..);
                    continue;
                }
                O::Rot2 | O::Rot3 => {
                    let n = stack.len().checked_sub(if op == O::Rot2 { 2 } else { 3 })?;
                    stack[n..].rotate_right(1);
                    continue;
                }
                O::LoadAttr if sequence.is_none() => {
                    let Expr::Path(p) = stack.pop()? else { return None };
                    Expr::Path(p.then(Step::Field(self.key()?))?)
                }
                O::BinarySubscr | O::StoreSubscr | O::StoreAttr => {
                    let step = if op == O::StoreAttr {
                        Step::Field(self.key()?)
                    } else {
                        let Expr::Index(i) = stack.pop()? else { return None };
                        Step::Item(i, 0)
                    };
                    let Expr::Path(p) = stack.pop()? else { return None };
                    let path = p.then(step)?;
                    let slot = b.slot(path);
                    if op == O::BinarySubscr {
                        b.emit(Op::Read(slot))
                    } else {
                        let src = b.reg(stack.pop()?)?;
                        b.stores.push(slot);
                        b.emit(Op::Store(slot, src));
                        continue;
                    }
                }
                O::BinaryAdd
                | O::BinarySub
                | O::BinaryMul
                | O::BinaryDiv
                | O::BinaryPow
                | O::InplaceAdd
                | O::InplaceSub => {
                    let r = b.reg(stack.pop()?)?;
                    let l = b.reg(stack.pop()?)?;
                    b.emit(match op {
                        O::BinaryAdd | O::InplaceAdd => Op::Add(l, r),
                        O::BinarySub | O::InplaceSub => Op::Sub(l, r),
                        O::BinaryMul => Op::Mul(l, r),
                        O::BinaryDiv => Op::Div(l, r),
                        _ => Op::Pow(l, r),
                    })
                }
                O::CompareGt if sequence.is_none() => {
                    let Expr::Index(0) = stack.pop()? else { return None };
                    let x = b.reg(stack.pop()?)?;
                    self.take(O::ToBool)?;
                    self.take(O::JumpIfFalse)?;
                    let delta = usize::from(self.word()?);
                    if self.ip + delta > end {
                        return None;
                    }
                    b.emit(Op::Positive(x));
                    continue;
                }
                _ => return None,
            };
            stack.push(x);
            if stack.len() > 48 || b.ops.len() > 128 {
                return None;
            }
        }
        (self.ip == end
            && stack.is_empty()
            && b.ops.iter().any(|op| matches!(op, Op::Store(..)))
            && b.paths.len() <= 32)
            .then_some(b)
    }
}

pub(crate) fn plan(f: &Function, interns: &Interns) -> Option<Plan> {
    use Opcode as O;
    let bytes = f.code.bytecode();
    if interns.get_str(f.name.name_id) == "__init__"
        || f.namespace_size > 64
        || bytes.len() > 512
        || !bytes.ends_with(&[O::LoadNone as u8, O::ReturnValue as u8])
        || f.is_async
        || f.is_generator
        || !f.cell_var_slots.is_empty()
        || !f.free_var_slots.is_empty()
    {
        return None;
    }
    let mut p = Parser {
        calls: vec![],
        f,
        interns,
        ip: 0,
        assigned: [false; 64],
        inputs: [false; 64],
    };
    let end = bytes.len() - 2;
    let mut bodies = vec![];
    let mut range = None;
    if bytes.first() == Some(&(O::LoadGlobalCallable as u8)) {
        p.ip = 1;
        let global = p.word()?;
        if interns.get_str(StringId::from_index(p.word()?)) != "range" {
            return None;
        }
        let op = p.op()?;
        let n = p.local(op)?;
        p.input(n)?;
        p.take(O::CallFunction)?;
        if p.byte()? != 1 {
            return None;
        }
        p.take(O::GetIter)?;
        let (head, exit) = p.header()?;
        if exit != end {
            return None;
        }
        p.take(O::StoreLocal)?;
        p.assign()?;
        range = Some((global, n));
        while p.ip + 3 < end {
            let op = p.op()?;
            let seq = p.local(op)?;
            p.input(seq)?;
            p.take(O::GetIter)?;
            let (inner, after) = p.header()?;
            if after > end {
                return None;
            }
            bodies.push(p.body(Some(seq), after.checked_sub(3)?)?);
            p.close(inner, after)?;
        }
        p.close(head, exit)?;
    } else {
        bodies.push(p.body(None, end)?);
    }
    if bodies.is_empty() {
        return None;
    }
    if super::debug_enabled() {
        eprintln!("mutation plan {}", interns.get_str(f.name.name_id));
    }
    Some(Plan {
        native: OnceLock::new(),
        range,
        bodies,
        calls: p.calls,
        resume: end,
    })
}

#[derive(Clone, Copy)]
enum Atom {
    Ref(HeapId),
    Number(f64, bool),
}
fn atom(value: &Value) -> Option<Atom> {
    match value {
        Value::Ref(id) => Some(Atom::Ref(*id)),
        Value::Float(x) if x.is_finite() => Some(Atom::Number(*x, false)),
        Value::Int(0) => Some(Atom::Number(0., true)),
        _ => None,
    }
}
fn seq_len(vm: &VM<'_>, id: HeapId) -> Option<usize> {
    match vm.heap.get(id) {
        HeapData::List(l) => Some(l.items().len()),
        HeapData::Tuple(t) => Some(t.as_slice().len()),
        _ => None,
    }
}
fn item(vm: &VM<'_>, id: HeapId, i: usize) -> Option<Atom> {
    match vm.heap.get(id) {
        HeapData::List(l) if i < l.items().len() => l.items().map_item(i, atom),
        HeapData::Tuple(t) => atom(t.as_slice().get(i)?),
        _ => None,
    }
}

#[derive(Default)]
pub(crate) struct Frame {
    values: SmallVec<[f64; 16]>,
    integers: SmallVec<[bool; 16]>,
    locations: SmallVec<[(Place, usize); 12]>,
    writes: SmallVec<[(Place, usize); 8]>,
    classes: SmallVec<[HeapId; 4]>,
}

impl Frame {
    fn resolve(&mut self, vm: &VM<'_>, args: &[Value], row: Option<Atom>, path: Path) -> Option<(Atom, Option<Place>)> {
        let mut a = if path.root == u8::MAX {
            row?
        } else {
            atom(args.get(usize::from(path.root))?)?
        };
        let mut place = None;
        for step in path.steps.into_iter().flatten() {
            let Atom::Ref(id) = a else { return None };
            match step {
                Step::Item(i, n) => {
                    if n != 0 && seq_len(vm, id)? != usize::from(n) {
                        return None;
                    }
                    place = matches!(vm.heap.get(id), HeapData::List(_)).then_some(Place::Index(id, usize::from(i)));
                    a = item(vm, id, usize::from(i))?;
                }
                Step::Field(key) => {
                    let HeapData::Instance(inst) = vm.heap.get(id) else {
                        return None;
                    };
                    let class = inst.class();
                    if !self.classes.contains(&class) {
                        let HeapData::Class(c) = vm.heap.get(class) else {
                            return None;
                        };
                        if !c.data_descriptor_free() || !c.bases().is_empty() || c.namespace().len() > 64 {
                            return None;
                        }
                        for (key, _) in c.namespace() {
                            let Value::InternString(name) = key else { return None };
                            if matches!(
                                vm.interns.get_str(*name),
                                "__getattribute__"
                                    | "__getattr__"
                                    | "__setattr__"
                                    | "__dataclass_fields__"
                                    | "__dataclass_params__"
                            ) {
                                return None;
                            }
                        }
                        self.classes.push(class);
                    }
                    let hint = Cell::new(0);
                    a = atom(inst.attrs().jit_field(key, &hint)?)?;
                    place = Some(Place::Field(id, hint.get()));
                }
            }
        }
        Some((a, place))
    }

    fn bind(&mut self, vm: &VM<'_>, args: &[Value], row: Option<Atom>, body: &Body) -> Option<[usize; 32]> {
        let mut slots = [0; 32];
        for &(path, n) in &body.unpack {
            let (Atom::Ref(id), _) = self.resolve(vm, args, row, path)? else {
                return None;
            };
            if seq_len(vm, id)? != usize::from(n) {
                return None;
            }
        }
        for (i, &path) in body.paths.iter().enumerate() {
            let (Atom::Number(v, int), place) = self.resolve(vm, args, row, path)? else {
                return None;
            };
            let idx = if let Some((_, idx)) = self.locations.iter().find(|(p, _)| Some(*p) == place) {
                *idx
            } else {
                let idx = self.values.len();
                self.values.push(v);
                self.integers.push(int);
                if let Some(p) = place {
                    self.locations.push((p, idx));
                }
                idx
            };
            slots[i] = idx;
            if body.stores.contains(&i) {
                let p = place?;
                if !self.writes.contains(&(p, idx)) {
                    self.writes.push((p, idx));
                }
            }
        }
        Some(slots)
    }

    pub(crate) fn commit(self, vm: &mut VM<'_>) {
        for (place, i) in self.writes {
            let value = if self.integers[i] {
                Value::Int(0)
            } else {
                Value::Float(self.values[i])
            };
            match place {
                Place::Index(id, k) => {
                    let HeapReadOutput::List(list) = vm.heap.read(id) else {
                        unreachable!()
                    };
                    list.get_mut(vm.heap).jit_replace(k, value);
                }
                Place::Field(id, k) => {
                    let HeapReadOutput::Instance(instance) = vm.heap.read(id) else {
                        unreachable!()
                    };
                    instance.attrs_mut().get_mut(vm.heap).jit_replace(k, value);
                }
            }
        }
    }
}

use std::sync::OnceLock;

use cranelift_codegen::{
    Context,
    ir::{
        AbiParam, FuncRef, InstBuilder, MemFlagsData, Signature,
        condcodes::{FloatCC, IntCC},
        types::{F64, I8, I64},
    },
    isa::TargetFrontendConfig,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};

use super::{
    Compiled, Ty,
    translate::{load_word, store_word},
};

/// Slot numbers describe aliasing, independent of concrete heap identities.
#[derive(PartialEq, Eq, Default)]
struct Layout {
    rows: SmallVec<[(usize, [usize; 32]); 1]>,
    tags: SmallVec<[bool; 16]>,
}
struct Artifact {
    /// A clone of a session can reuse a function ID for different code.
    targets: Vec<(FunctionId, u64)>,
    layout: Layout,
    out: SmallVec<[bool; 16]>,
    code: Compiled,
}

pub(crate) struct Program {
    pub(super) helpers: Vec<(FunctionId, usize)>,
    ops: Vec<Op>,
    words: usize,
}
impl Plan {
    pub(crate) fn run(
        &self,
        vm: &VM<'_>,
        args: &[Value],
        compile: impl FnOnce(&Program) -> Option<Compiled>,
    ) -> Option<Frame> {
        let runs = if let Some((global, n)) = self.range {
            if !matches!(vm.globals.get(usize::from(global)), Some(Value::Undefined)) {
                return None;
            }
            let Value::Int(count) = args.get(usize::from(n))? else {
                return None;
            };
            if *count < i64::from(super::hot_threshold()) || *count <= 0 {
                return None;
            }
            *count
        } else {
            1
        };
        let mut frame = Frame::default();
        let mut layout = Layout::default();
        let mut work = 0;
        for (i, b) in self.bodies.iter().enumerate() {
            let seq = if let Some(local) = b.sequence {
                Some(args.get(usize::from(local))?.ref_id()?)
            } else {
                None
            };
            let count = if let Some(id) = seq { seq_len(vm, id)? } else { 1 };
            if count == 0 || count > 32 {
                return None;
            }
            work += count * b.ops.len();
            if work > 768 || layout.rows.len() + count > 64 {
                return None;
            }
            for j in 0..count {
                let row = if let Some(id) = seq {
                    Some(item(vm, id, j)?)
                } else {
                    None
                };
                layout.rows.push((i, frame.bind(vm, args, row, b)?));
            }
        }
        layout.tags.clone_from(&frame.integers);
        let artifact = self
            .native
            .get_or_init(|| {
                let mut targets = Vec::new();
                let mut helpers = Vec::new();
                for &(slot, count) in &self.calls {
                    let Value::DefFunction(id) = vm.globals.get(usize::from(slot))? else {
                        return None;
                    };
                    targets.push((*id, vm.interns.get_function(*id).jit_fingerprint()));
                    helpers.push((*id, count));
                }
                let mut out = layout.tags.clone();
                let mut ops = vec![];
                for (i, slots) in &layout.rows {
                    // Unpacked values are snapshots even when a later subscript store aliases the source.
                    let mut snapshot = [None; 32];
                    for (j, p) in self.bodies[*i].paths.iter().enumerate() {
                        if matches!(p.steps.iter().flatten().next_back(),Some(Step::Item(_,n)) if *n>0) {
                            snapshot[j] = Some((ops.len(), out[slots[j]]));
                            ops.push(Op::Read(slots[j]));
                        }
                    }
                    let base = ops.len();
                    let mut tags = vec![];
                    for op in &self.bodies[*i].ops {
                        let (op, integer) = match *op {
                            Op::Read(x) => match snapshot[x] {
                                Some((j, t)) => (Op::Copy(j), t),
                                None => (Op::Read(slots[x]), out[slots[x]]),
                            },
                            Op::Constant(_) => (*op, false),
                            Op::IntZero => (*op, true),
                            Op::Copy(_) => return None,
                            Op::Call(site, mut args) => {
                                for arg in &mut args[..self.calls[site].1] {
                                    if tags[*arg] {
                                        return None;
                                    }
                                    *arg += base;
                                }
                                (Op::Call(site, args), false)
                            }
                            Op::Store(x, v) => {
                                out[slots[x]] = tags[v];
                                (Op::Store(slots[x], base + v), false)
                            }
                            Op::Positive(x) => (Op::Positive(base + x), false),
                            Op::Add(x, y) | Op::Sub(x, y) | Op::Mul(x, y) | Op::Div(x, y) | Op::Pow(x, y) => {
                                if tags[x] && tags[y] {
                                    if !matches!(op, Op::Add(..) | Op::Sub(..) | Op::Mul(..)) {
                                        return None;
                                    }
                                    ops.push(Op::IntZero);
                                    tags.push(true);
                                    continue;
                                }
                                (
                                    match op {
                                        Op::Add(..) => Op::Add(base + x, base + y),
                                        Op::Sub(..) => Op::Sub(base + x, base + y),
                                        Op::Mul(..) => Op::Mul(base + x, base + y),
                                        Op::Div(..) => Op::Div(base + x, base + y),
                                        _ => Op::Pow(base + x, base + y),
                                    },
                                    false,
                                )
                            }
                        };
                        ops.push(op);
                        tags.push(integer);
                    }
                }
                if self.range.is_some() && out != layout.tags {
                    return None;
                }
                let code = compile(&Program {
                    ops,
                    helpers,
                    words: out.len(),
                })?;
                Some(Artifact {
                    targets,
                    layout: Layout {
                        rows: layout.rows.clone(),
                        tags: layout.tags.clone(),
                    },
                    out,
                    code,
                })
            })
            .as_ref()?;
        // The entire region is numeric and cannot rebind a global. One check per
        // invocation therefore covers all the calls in every iteration.
        for (&(slot, _), &(expected, fingerprint)) in self.calls.iter().zip(&artifact.targets) {
            let Value::DefFunction(id) = vm.globals.get(usize::from(slot))? else {
                return None;
            };
            if *id != expected || vm.interns.get_function(*id).jit_fingerprint() != fingerprint {
                return None;
            }
        }
        if artifact.layout != layout {
            return None;
        }
        let mut scratch: SmallVec<[i64; 64]> = smallvec::smallvec![0i64;artifact.code.scratch_len()];
        if !self.calls.is_empty() && !vm.fill_scratch(&artifact.code, &mut scratch) {
            return None;
        }
        let data = &mut scratch[Compiled::SLOTS..];
        for (s, x) in data.iter_mut().zip(&frame.values) {
            *s = x.to_bits().cast_signed();
        }
        for i in 0..runs {
            if i % 32 == 0 {
                vm.heap.tracker().check_memory_time().ok()?;
            }
            if artifact.code.run(&mut scratch) == 0 {
                return None;
            }
        }
        for (x, s) in frame.values.iter_mut().zip(&scratch[Compiled::SLOTS..]) {
            *x = f64::from_bits(s.cast_unsigned());
            if !x.is_finite() {
                return None;
            }
        }
        frame.integers.clone_from(&artifact.out);
        if super::debug_enabled() {
            eprintln!("mutation success {runs} {}", frame.writes.len());
        }
        Some(frame)
    }
}

/// Negative or zero bases fall back to Python for domain and zero checks.
extern "C" fn power(base: f64, exp: f64) -> f64 {
    if base > 0.0 { base.powf(exp) } else { f64::NAN }
}

impl Program {
    pub(super) fn words(&self) -> usize {
        Compiled::SLOTS + self.words
    }
    /// Use the ordinary region ABI. Every address is a constant displacement
    /// into the scratch slice whose length is checked by Compiled::run.
    pub(super) fn emit(
        &self,
        ctx: &mut Context,
        target: TargetFrontendConfig,
        callees: &[FuncRef],
    ) -> Result<(), &'static str> {
        let mut bc = FunctionBuilderContext::new();
        let mut fb = FunctionBuilder::new(&mut ctx.func, &mut bc);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        let scratch = fb.block_params(entry)[0];
        let mut sig = Signature::new(target.default_call_conv);
        sig.params.extend([AbiParam::new(F64); 2]);
        sig.returns.push(AbiParam::new(F64));
        let pow = fb.import_signature(sig);
        let zero = fb.ins().f64const(0.);
        let inf = fb.ins().f64const(f64::INFINITY);
        let mut regs = Vec::new();
        let mut valid = fb.ins().iconst(I8, 1);
        let depth = fb.ins().iconst(I64, 1);
        for &op in &self.ops {
            let v = match op {
                Op::Call(site, args) => {
                    let mut params = vec![scratch, depth];
                    params.extend(args[..self.helpers[site].1].iter().map(|&i| regs[i]));
                    let call = fb.ins().call(callees[site], &params);
                    let tag = fb.inst_results(call)[0];
                    let bits = fb.inst_results(call)[1];
                    // Bail and non-float results both discard the staged writes.
                    let ok = fb.ins().icmp_imm_s(IntCC::Equal, tag, super::type_tag(Ty::Float));
                    valid = fb.ins().band(valid, ok);
                    fb.ins().bitcast(F64, MemFlagsData::new(), bits)
                }
                Op::Copy(i) => regs[i],
                Op::Read(x) => {
                    if x >= self.words {
                        return Err("slot");
                    }
                    load_word(&mut fb, scratch, Ty::Float, Compiled::SLOTS + x)
                }
                Op::Constant(v) => fb.ins().f64const(v),
                Op::IntZero => zero,
                Op::Add(a, b) => fb.ins().fadd(regs[a], regs[b]),
                Op::Sub(a, b) => fb.ins().fsub(regs[a], regs[b]),
                Op::Mul(a, b) => fb.ins().fmul(regs[a], regs[b]),
                Op::Div(a, b) => fb.ins().fdiv(regs[a], regs[b]),
                Op::Pow(a, b) => {
                    let address = fb.ins().iconst(I64, power as *const () as i64);
                    let call = fb.ins().call_indirect(pow, address, &[regs[a], regs[b]]);
                    fb.inst_results(call)[0]
                }
                Op::Positive(a) => {
                    let ok = fb.ins().fcmp(FloatCC::GreaterThan, regs[a], zero);
                    valid = fb.ins().band(valid, ok);
                    zero
                }
                Op::Store(x, a) => {
                    if x >= self.words {
                        return Err("slot");
                    }
                    store_word(&mut fb, scratch, Ty::Float, regs[a], Compiled::SLOTS + x);
                    zero
                }
            };
            if matches!(op, Op::Div(..) | Op::Pow(..)) {
                let abs = fb.ins().fabs(v);
                let ok = fb.ins().fcmp(FloatCC::LessThan, abs, inf);
                valid = fb.ins().band(valid, ok);
            }
            regs.push(v);
        }
        let status = fb.ins().uextend(I64, valid);
        fb.ins().return_(&[status]);
        fb.seal_all_blocks();
        fb.finalize(target);
        Ok(())
    }
}
