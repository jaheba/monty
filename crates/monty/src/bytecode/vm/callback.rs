//! Re-enter a plain Python callback without unwinding to its frozen caller.
//! Both frames keep their normal layout, so a call can suspend at any point.
//! The caller owns the iterator, current item and (for reduce) accumulator.

use std::mem;

use super::{FrameResult, VM};
use crate::{
    builtins::{Builtins, BuiltinsFunctions},
    bytecode::callback::CallbackLoop,
    exception_private::{ExcType, ExcTypeExt, RunResult},
    function::ExactPositionalCall,
    py_value::PyValue,
    value::Value,
};

/// A reusable call keeps the same frozen caller until it exits the loop.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum CallbackState {
    Unchecked,
    Ineligible,
    Repeating,
}

impl VM<'_> {
    /// A miss leaves the return value on the stack for normal dispatch. A hit
    /// keeps the callback's existing recursion reservation and call site.
    #[inline(never)]
    pub(super) fn repeat_callback(&mut self, plan: &CallbackLoop) -> RunResult<bool> {
        if self.dispatch_countdown <= plan.advance + plan.invoke {
            return Ok(false);
        }
        let caller = self.suspended_frames.last_mut().expect("checked frozen caller");
        let parent = caller.stack_base();
        let slot = |index: u8| parent + usize::from(index);
        let frame = &self.current_frame;
        let locals = frame.stack_base();
        let source = slot(plan.iterator);
        let arity = 1 + usize::from(plan.accumulator.is_some());
        if self.stack.len() != locals + usize::from(frame.locals_count) + 1
            || self.exception_stack.len() != frame.exception_stack_base()
            || frame.namespace.is_some()
        {
            return Ok(false);
        }
        // Only item and accumulator are updated in the frozen parent. The
        // function, next builtin and iterator identities survive each restart.
        if caller.callback == CallbackState::Unchecked {
            caller.callback = CallbackState::Ineligible;
            let Value::DefFunction(id) = self.stack[slot(plan.function)] else {
                return Ok(false);
            };
            let call = self.interns.get_function(id).exact_positional_call();
            if frame.function_id != Some(id)
                || !matches!(call, Some(ExactPositionalCall::Sync(n)) if n == arity)
                || !matches!(
                    self.stack[slot(plan.next)],
                    Value::Builtin(Builtins::Function(BuiltinsFunctions::Next))
                )
                || frame.should_return
                || frame.is_initializer
                || !matches!(frame.result, FrameResult::Value)
                || !frame.generator.is_plain()
                || PyValue::native_iterator(&self.stack[source], self).is_none()
            {
                return Ok(false);
            }
            self.suspended_frames
                .last_mut()
                .expect("checked frozen caller")
                .callback = CallbackState::Repeating;
        }
        let output = self.pop();
        // An argument may alias the iterator. Release the old locals before
        // holding the reader used to advance it.
        for value in &mut self.stack[locals..] {
            mem::replace(value, Value::Undefined).drop_with(self.heap);
        }
        if let Some(acc) = plan.accumulator {
            mem::replace(&mut self.stack[slot(acc)], output).drop_with(self.heap);
        } else {
            output.drop_with(self.heap);
        }
        self.dispatch_countdown -= plan.advance;
        let next = PyValue::native_iterator(&self.stack[source], self)
            .expect("iterator retained by the frozen caller")
            .next_sync(self)
            .and_then(|item| item.ok_or_else(ExcType::stop_iteration));
        let value = match next {
            Ok(value) => value,
            Err(error) => {
                // Exhaustion and errors belong to next_ in the caller, with
                // its usual exception table (including reduce's handler).
                self.pop_frame();
                self.instruction_ip = plan.next_call;
                self.current_frame.ip = plan.next_resume;
                return Err(error);
            }
        };
        self.dispatch_countdown -= plan.invoke;
        mem::replace(&mut self.stack[locals + arity - 1], value.clone_with_heap(self.heap)).drop_with(self.heap);
        mem::replace(&mut self.stack[slot(plan.item)], value).drop_with(self.heap);
        if let Some(acc) = plan.accumulator {
            let accumulator = self.stack[slot(acc)].clone_with_heap(self.heap);
            mem::replace(&mut self.stack[locals], accumulator).drop_with(self.heap);
        }
        self.current_frame.ip = 0;
        self.current_frame.import_from_module = None;
        Ok(true)
    }
}
