//! The dispatch loop's fast path: common instructions that cannot throw or
//! call out, run with the instruction pointer and bytecode held in locals.

use std::{mem, sync::Arc};

use super::{CHECK_INTERVAL, Step, Vm, ops};
use crate::{bytecode::Opcode, error::RunResult, heap::JsHeapData, value::JsValue};

impl Vm<'_> {
    /// Runs the current frame's simple instructions inline, then executes the
    /// first other one (or the one due a limit checkpoint) through `step`.
    ///
    /// Every arm here is infallible and leaves the frame stack alone, so the
    /// frame's `ip` only needs writing back before `step` takes over.
    pub(super) fn fast_step(&mut self) -> RunResult<Step> {
        let frame = self.frames.last().expect("a frame is running");
        let function = Arc::clone(&frame.function);
        let (bytecode, constants) = (&function.code.bytecode[..], &function.code.constants[..]);
        let base = frame.base;
        let mut ip = frame.ip;
        let u16_at = |at: usize| usize::from(u16::from_le_bytes([bytecode[at], bytecode[at + 1]]));
        let i16_at = |at: usize| isize::from(i16::from_le_bytes([bytecode[at], bytecode[at + 1]]));
        // `step` adds the tick that reaches `CHECK_INTERVAL` and checkpoints
        while self.ticks < CHECK_INTERVAL - 1 {
            let Some(op) = bytecode.get(ip).copied().and_then(Opcode::decode) else {
                break;
            };
            match op {
                Opcode::LoadLocal | Opcode::LoadLocalChecked => {
                    let slot = u16_at(ip + 1);
                    let value = &mut self.stack[base + slot];
                    // Only the slow path needs the name operand to report a TDZ error.
                    if op == Opcode::LoadLocalChecked && *value == JsValue::Hole {
                        break;
                    }
                    ip += if op == Opcode::LoadLocalChecked { 5 } else { 3 };
                    // A discarded ++/-- loads, updates and stores the same local. Keep
                    // numbers in their slot unless a checkpoint falls inside the sequence.
                    if let JsValue::Number(n) = value
                        && bytecode.get(ip) == Some(&(Opcode::IncDec as u8))
                        && bytecode.get(ip + 2) == Some(&(Opcode::StoreLocal as u8))
                        && u16_at(ip + 3) == slot
                        && self.ticks < CHECK_INTERVAL - 3
                    {
                        *n += f64::from(i8::from_le_bytes([bytecode[ip + 1]]));
                        self.ticks += 2;
                        ip += 5;
                    } else {
                        let value = value.clone_with_heap(&self.session.heap);
                        self.stack.push(value);
                    }
                }
                Opcode::StoreLocal => {
                    let value = self.stack.pop().expect("operand stack underflow");
                    let old = mem::replace(&mut self.stack[base + u16_at(ip + 1)], value);
                    old.drop_with(&mut self.session.heap);
                    ip += 3;
                }
                Opcode::LoadCell | Opcode::LoadCellChecked => {
                    let JsValue::Ref(cell) = self.stack[base + u16_at(ip + 1)] else {
                        break;
                    };
                    let JsHeapData::Cell(value) = self.session.heap.get(cell) else {
                        break;
                    };
                    if op == Opcode::LoadCellChecked && *value == JsValue::Hole {
                        break;
                    }
                    let value = value.clone_with_heap(&self.session.heap);
                    self.stack.push(value);
                    ip += if op == Opcode::LoadCellChecked { 5 } else { 3 };
                }
                Opcode::StoreCell => {
                    let JsValue::Ref(cell) = self.stack[base + u16_at(ip + 1)] else {
                        break;
                    };
                    if !matches!(self.session.heap.get(cell), JsHeapData::Cell(_)) {
                        break;
                    }
                    let value = self.stack.pop().expect("operand stack underflow");
                    let JsHeapData::Cell(contents) = self.session.heap.get_mut(cell) else {
                        unreachable!("checked above")
                    };
                    let old = mem::replace(contents, value);
                    old.drop_with(&mut self.session.heap);
                    ip += 3;
                }
                Opcode::LoadScript => {
                    let value = &self.session.script.values[u16_at(ip + 1)];
                    if *value == JsValue::Hole {
                        break;
                    }
                    let value = value.clone_with_heap(&self.session.heap);
                    self.stack.push(value);
                    ip += 5;
                }
                Opcode::StoreScript => {
                    let value = self.stack.pop().expect("operand stack underflow");
                    let old = mem::replace(&mut self.session.script.values[u16_at(ip + 1)], value);
                    old.drop_with(&mut self.session.heap);
                    ip += 3;
                }
                Opcode::LoadConst => {
                    self.stack.push(constants[u16_at(ip + 1)].to_value());
                    ip += 3;
                }
                Opcode::LoadInt => {
                    let value = i8::from_le_bytes([bytecode[ip + 1]]);
                    self.stack.push(JsValue::Number(f64::from(value)));
                    ip += 2;
                }
                Opcode::LoadUndefined => {
                    self.stack.push(JsValue::Undefined);
                    ip += 1;
                }
                Opcode::LoadTrue | Opcode::LoadFalse => {
                    self.stack.push(JsValue::Bool(op == Opcode::LoadTrue));
                    ip += 1;
                }
                Opcode::Pop => {
                    let value = self.stack.pop().expect("operand stack underflow");
                    value.drop_with(&mut self.session.heap);
                    ip += 1;
                }
                Opcode::Dup => {
                    let value = self.stack.last().expect("operand stack underflow");
                    let value = value.clone_with_heap(&self.session.heap);
                    self.stack.push(value);
                    ip += 1;
                }
                Opcode::Add
                | Opcode::Sub
                | Opcode::Mul
                | Opcode::Div
                | Opcode::Mod
                | Opcode::BitAnd
                | Opcode::BitOr
                | Opcode::BitXor
                | Opcode::Shl
                | Opcode::Shr
                | Opcode::UShr => {
                    let [.., JsValue::Number(x), JsValue::Number(y)] = self.stack[..] else {
                        break;
                    };
                    self.stack.pop();
                    *self.stack.last_mut().expect("operand") = JsValue::Number(ops::arithmetic(op, x, y));
                    ip += 1;
                }
                Opcode::Lt | Opcode::Le | Opcode::Gt | Opcode::Ge => {
                    let [.., JsValue::Number(x), JsValue::Number(y)] = self.stack[..] else {
                        break;
                    };
                    self.stack.pop();
                    let result = ops::compare_numbers(op, x, y);
                    ip += 1;
                    // Branch on the comparison directly, counting both instructions.
                    if bytecode.get(ip) == Some(&(Opcode::JumpIfFalse as u8)) && self.ticks < CHECK_INTERVAL - 2 {
                        self.stack.pop();
                        let offset = if result { 0 } else { i16_at(ip + 1) };
                        ip = (ip + 3).wrapping_add_signed(offset);
                        self.ticks += 1;
                    } else {
                        *self.stack.last_mut().expect("operand") = JsValue::Bool(result);
                    }
                }
                Opcode::StrictEq | Opcode::StrictNe => {
                    let rhs = self.stack.pop().expect("operand stack underflow");
                    let lhs = self.stack.pop().expect("operand stack underflow");
                    let equal = self.strict_equals(&lhs, &rhs);
                    lhs.drop_with(&mut self.session.heap);
                    rhs.drop_with(&mut self.session.heap);
                    self.stack.push(JsValue::Bool(equal == (op == Opcode::StrictEq)));
                    ip += 1;
                }
                Opcode::IncDec => {
                    let Some(JsValue::Number(number)) = self.stack.last_mut() else {
                        break;
                    };
                    *number += f64::from(i8::from_le_bytes([bytecode[ip + 1]]));
                    ip += 2;
                }
                Opcode::Not => {
                    let value = self.stack.pop().expect("operand stack underflow");
                    let truthy = self.to_boolean(&value);
                    value.drop_with(&mut self.session.heap);
                    self.stack.push(JsValue::Bool(!truthy));
                    ip += 1;
                }
                Opcode::Jump => ip = (ip + 3).wrapping_add_signed(i16_at(ip + 1)),
                Opcode::JumpIfFalse | Opcode::JumpIfTrue => {
                    let value = self.stack.pop().expect("operand stack underflow");
                    let truthy = self.to_boolean(&value);
                    value.drop_with(&mut self.session.heap);
                    let offset = if truthy == (op == Opcode::JumpIfTrue) {
                        i16_at(ip + 1)
                    } else {
                        0
                    };
                    ip = (ip + 3).wrapping_add_signed(offset);
                }
                _ => break,
            }
            self.ticks += 1;
        }
        self.frames.last_mut().expect("a frame is running").ip = ip;
        self.step()
    }
}
