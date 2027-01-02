//! Compile the non-suspending path between successive calls in a frozen loop.
//!
//! Only the builtin implementations of reduce and filter opt in. Walk the
//! emitted loop once, following its jumps. Each instruction we elide must be
//! accounted for here. If the compiler or frozen source changes shape, leave
//! the original code alone and let the interpreter run it.

use super::Opcode::{self, CallFunction, CompareIs, Jump, JumpIfFalse, LoadNone, LoadTrue, StoreLocal, ToBool};
use crate::frozen::FrozenFunction;

/// Slots and offsets are relative to the owning frozen function. The caller
/// stays parked at `resume` while its callback runs.
#[derive(Debug, Clone, Copy)]
pub(super) struct CallbackLoop {
    pub resume: usize,
    pub next_call: usize,
    pub next_resume: usize,
    pub next: u8,
    pub iterator: u8,
    pub item: u8,
    pub function: u8,
    /// Only reduce carries a value between calls.
    pub accumulator: Option<u8>,
    /// Original dispatches up to and including next(), then up to the callback.
    pub advance: u8,
    pub invoke: u8,
}

impl CallbackLoop {
    pub fn compile(kind: FrozenFunction, bytes: &[u8], header: usize) -> Option<Self> {
        let mut path = Path {
            bytes,
            ip: header,
            steps: 0,
        };
        path.expect(LoadTrue)?;
        path.expect(ToBool)?;
        path.branch(JumpIfFalse, false)?;
        let next = path.load()?;
        let iterator = path.load()?;
        let next_call = path.ip;
        path.expect(CallFunction)?;
        if path.byte()? != 1 {
            return None;
        }
        let next_resume = path.ip;
        let to_next = path.steps;
        path.steps = 0;
        path.expect(StoreLocal)?;
        let item = path.byte()?;
        let (function, accumulator) = match kind {
            FrozenFunction::FunctoolsReduce => {
                // Successful next() jumps over the StopIteration handler.
                path.branch(Jump, true)?;
                (path.load()?, Some(path.load()?))
            }
            FrozenFunction::FilterNext => {
                // A Python callback always takes the "function is not None" arm.
                let function = path.load()?;
                path.expect(LoadNone)?;
                path.expect(CompareIs)?;
                path.expect(ToBool)?;
                path.branch(JumpIfFalse, true)?;
                if path.load()? != function {
                    return None;
                }
                (function, None)
            }
            _ => return None,
        };
        if path.load()? != item {
            return None;
        }
        path.expect(CallFunction)?;
        if path.byte()? != 1 + u8::from(accumulator.is_some()) {
            return None;
        }
        let resume = path.ip;
        let invoke = path.steps;
        path.steps = 0;
        if let Some(slot) = accumulator {
            path.expect(StoreLocal)?;
            if path.byte()? != slot {
                return None;
            }
        } else {
            // Only a rejected item goes straight back around the filter loop.
            path.expect(ToBool)?;
            path.branch(JumpIfFalse, true)?;
        }
        path.branch(Jump, true)?;
        // The VM caches the identity of these three inputs across a restart.
        // Neither assignment in the loop may overwrite one of them.
        let inputs = [function, next, iterator];
        if inputs.contains(&item) || accumulator.is_some_and(|acc| acc == item || inputs.contains(&acc)) {
            return None;
        }
        (path.ip == header).then_some(Self {
            resume,
            next_call,
            next_resume,
            next,
            iterator,
            item,
            function,
            accumulator,
            advance: path.steps + to_next,
            invoke,
        })
    }
}

/// A bounded walk over the small set of instructions we can fuse. No
/// instruction is fetched from a jump target without checking its opcode.
struct Path<'a> {
    bytes: &'a [u8],
    ip: usize,
    steps: u8,
}

impl Path<'_> {
    fn byte(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.ip)?;
        self.ip += 1;
        Some(byte)
    }

    fn op(&mut self) -> Option<Opcode> {
        self.steps += 1;
        Opcode::from_repr(self.byte()?)
    }

    fn expect(&mut self, op: Opcode) -> Option<()> {
        (self.op()? == op).then_some(())
    }

    fn load(&mut self) -> Option<u8> {
        match self.op()? {
            Opcode::LoadLocal0 => Some(0),
            Opcode::LoadLocal1 => Some(1),
            Opcode::LoadLocal2 => Some(2),
            Opcode::LoadLocal3 => Some(3),
            Opcode::LoadLocal => self.byte(),
            _ => None,
        }
    }

    fn branch(&mut self, op: Opcode, taken: bool) -> Option<()> {
        self.expect(op)?;
        let offset = i16::from_le_bytes([self.byte()?, self.byte()?]);
        if taken {
            self.ip = self.ip.checked_add_signed(isize::from(offset))?;
        }
        Some(())
    }
}
