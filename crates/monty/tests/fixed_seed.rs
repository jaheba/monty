//! The process-wide seed policy covers both Random instances and module functions.
use monty::{MontyRun, runtime::RuntimeDef};
use monty_types::{CompileOptions, ExcType};

#[test]
fn fixed_seed() {
    const RUNTIME: RuntimeDef = RuntimeDef::standard().with_fixed_seed(42).without_module("time");
    RUNTIME.install("fixed-v1");
    let run = |code: &str| {
        MontyRun::new(
            format!("import random\n{code}"),
            "test.py",
            vec![],
            CompileOptions::default(),
        )
        .unwrap()
        .run_no_limits(vec![])
    };
    let draws = "assert random.random() == 0.6394267984578837\nrandom.Random().random()";
    assert_eq!(run(draws).unwrap(), run(draws).unwrap());
    assert_eq!(run("import time").unwrap_err().exc_type(), ExcType::ModuleNotFoundError);
    for code in [
        "random.seed()",
        "random.seed(None)",
        "random.seed(5)",
        "random.Random(1)",
        "random.Random().seed(7)",
        "random.setstate(random.getstate())",
        "random.Random().setstate(random.getstate())",
    ] {
        assert_eq!(run(code).unwrap_err().exc_type(), ExcType::PermissionError, "{code}");
    }
}
