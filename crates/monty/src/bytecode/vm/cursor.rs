//! Instruction state kept local while handlers operate directly on the stack.
//! A failed specialization must leave both operands available to the general handler.

use std::cmp::Ordering;

use super::{Opcode, VM};
use crate::{heap::Heap, types::long_int::i64_cmp_f64, value::Value};

pub(super) struct Cursor<'code> {
    bytes: &'code [u8],
    pub(super) ip: usize,
    base: usize,
    pub(super) countdown: u8,
}

impl<'code> Cursor<'code> {
    #[inline]
    pub(super) fn new(vm: &VM<'code>) -> Self {
        let frame = &vm.current_frame;
        Self {
            bytes: frame.bytecode,
            ip: frame.ip,
            base: frame.stack_base(),
            countdown: vm.dispatch_countdown,
        }
    }

    /// The exception site is the opcode offset. The resume offset is the next
    /// unread byte, including any operands the cached path has already decoded.
    #[inline]
    pub(super) fn publish(&self, vm: &mut VM<'_>, site: usize) {
        vm.dispatch_countdown = self.countdown;
        vm.instruction_ip = site;
        vm.current_frame.ip = self.ip;
    }

    #[inline]
    pub(super) fn byte(&mut self) -> u8 {
        let value = self.bytes[self.ip];
        self.ip += 1;
        value
    }

    #[inline]
    pub(super) fn word(&mut self) -> u16 {
        u16::from_le_bytes([self.byte(), self.byte()])
    }

    #[inline]
    pub(super) fn load_local(&self, stack: &mut Vec<Value>, heap: &Heap, slot: u16) -> bool {
        if stack.len() == stack.capacity() {
            return false;
        }
        let value = match stack[self.base + usize::from(slot)] {
            Value::Undefined => return false,
            Value::Ref(id) => {
                heap.inc_ref(id);
                Value::Ref(id)
            }
            ref v => v.copy_immediate(),
        };
        stack.push(value);
        true
    }

    #[inline]
    pub(super) fn store_local(&self, stack: &mut Vec<Value>, slot: u16) -> bool {
        let index = self.base + usize::from(slot);
        if matches!(stack[index], Value::Ref(_)) {
            return false;
        }
        let value = stack.pop().expect("stack underflow");
        // drop-lint: ignore drop value::Value — The displaced local is immediate.
        stack[index] = value;
        true
    }

    #[inline]
    pub(super) fn jump(&mut self) {
        let offset = self.word().cast_signed();
        self.ip = self
            .ip
            .checked_add_signed(isize::from(offset))
            .expect("jump outside bytecode");
    }

    #[inline]
    pub(super) fn branch(&mut self, stack: &mut Vec<Value>, op: Opcode) -> bool {
        let n = stack.len();
        let Value::Bool(truth) = stack[n - 1] else {
            return false;
        };
        let taken = truth == matches!(op, Opcode::JumpIfTrue | Opcode::JumpIfTrueOrPop);
        if !taken || matches!(op, Opcode::JumpIfTrue | Opcode::JumpIfFalse) {
            // drop-lint: allow Vec::truncate value::Value -- The branch consumed a boolean.
            stack.truncate(n - 1);
        }
        if taken {
            self.jump();
        } else {
            self.ip += 2;
        }
        true
    }
}

#[inline]
pub(super) fn pop_immediate(stack: &mut Vec<Value>) -> bool {
    let n = stack.len();
    if matches!(stack[n - 1], Value::Ref(_)) {
        return false;
    }
    // drop-lint: allow Vec::truncate value::Value -- The discarded operand is immediate.
    stack.truncate(n - 1);
    true
}

#[inline]
pub(super) fn dup_immediate(stack: &mut Vec<Value>, count: usize) -> bool {
    let n = stack.len();
    if stack.capacity() - n < count || stack[n - count..].iter().any(|v| matches!(v, Value::Ref(_))) {
        return false;
    }
    for i in n - count..n {
        stack.push(stack[i].copy_immediate());
    }
    true
}

/// Overflow leaves the original integers for the general arbitrary-precision path.
#[inline]
pub(super) fn arithmetic(
    stack: &mut Vec<Value>,
    int: impl FnOnce(i64, i64) -> Option<i64>,
    float: impl FnOnce(f64, f64) -> f64,
) -> bool {
    let n = stack.len();
    let result = match (&stack[n - 2], &stack[n - 1]) {
        (Value::Int(l), Value::Int(r)) => {
            let Some(v) = int(*l, *r) else {
                return false;
            };
            Value::Int(v)
        }
        (Value::Float(l), Value::Float(r)) => Value::Float(float(*l, *r)),
        (Value::Float(l), Value::Int(r)) => Value::Float(float(*l, *r as f64)),
        (Value::Int(l), Value::Float(r)) => Value::Float(float(*l as f64, *r)),
        _ => return false,
    };
    replace_pair(stack, result);
    true
}

#[inline]
pub(super) fn compare(stack: &mut Vec<Value>, op: Opcode) -> bool {
    let n = stack.len();
    let order = match (&stack[n - 2], &stack[n - 1]) {
        (Value::Int(l), Value::Int(r)) => Some(l.cmp(r)),
        (Value::Float(l), Value::Float(r)) => l.partial_cmp(r),
        (Value::Int(l), Value::Float(r)) => i64_cmp_f64(*l, *r),
        (Value::Float(l), Value::Int(r)) => i64_cmp_f64(*r, *l).map(Ordering::reverse),
        _ => return false,
    };
    let result = match op {
        Opcode::CompareEq => order == Some(Ordering::Equal),
        Opcode::CompareNe => order != Some(Ordering::Equal),
        Opcode::CompareLt => order.is_some_and(Ordering::is_lt),
        Opcode::CompareLe => order.is_some_and(Ordering::is_le),
        Opcode::CompareGt => order.is_some_and(Ordering::is_gt),
        Opcode::CompareGe => order.is_some_and(Ordering::is_ge),
        _ => unreachable!(),
    };
    replace_pair(stack, Value::Bool(result));
    true
}

/// Both operands have been checked to be immediate numeric values.
#[inline]
fn replace_pair(stack: &mut Vec<Value>, result: Value) {
    let n = stack.len();
    // drop-lint: ignore drop value::Value — Both matched operands are immediate.
    stack[n - 2] = result;
    // drop-lint: allow Vec::truncate value::Value -- The right operand is an immediate number.
    stack.truncate(n - 1);
}
