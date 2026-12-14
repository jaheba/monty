//! A custom CLI and pool worker with a fixed RNG seed and a native clock.
use std::process::ExitCode;

use monty::runtime::{Export, ModuleDef, RuntimeDef};
use monty_types::{BuiltinsFunctions, CallArgs, ExcType, MontyException, MontyObject};

#[global_allocator]
static ALLOC: monty_runtime::LimitedAllocator = monty_runtime::LimitedAllocator;

fn time(args: &CallArgs) -> Result<MontyObject, MontyException> {
    if args.args().len() + args.kwargs().len() != 0 {
        return Err(MontyException::new(
            ExcType::TypeError,
            Some("time() takes no arguments".into()),
        ));
    }
    Ok(MontyObject::float(0.0))
}

const CLOCK: ModuleDef = ModuleDef::new("time", &[("time", Export::Function(time))]);
const RUNTIME: RuntimeDef = RuntimeDef::standard()
    .without_builtin(BuiltinsFunctions::Eval)
    .without_builtin(BuiltinsFunctions::Exec)
    .with_fixed_seed(42)
    .replace_module(CLOCK);

fn main() -> ExitCode {
    RUNTIME.install("composed-v1");
    monty_runtime::main()
}
