//! Newly constructed sessions can share builtin storage, but never mutations.
use monty_ecma::{JsDump, JsProgress, JsRepl, JsSessionRef, dump};
use monty_types::{NamedValues, PrintWriter, ResourceLimits};

fn fresh() -> JsRepl {
    JsRepl::new("realm.js", ResourceLimits::default()).unwrap()
}

fn restore(bytes: &[u8]) -> JsRepl {
    let JsDump::Idle(repl) = JsDump::load(bytes).unwrap() else {
        panic!("expected idle session")
    };
    *repl
}

fn check(repl: JsRepl, code: &str, expected: f64) -> JsRepl {
    match repl.feed(code, &NamedValues::new(), PrintWriter::Disabled) {
        JsProgress::Complete { repl, value } => {
            assert_eq!(value.as_ref().as_float(), Some(expected));
            #[cfg(feature = "ref-count-return")]
            {
                let mut repl = repl;
                assert_eq!(repl.leaked_entries(), Vec::<String>::new());
                repl
            }
            #[cfg(not(feature = "ref-count-return"))]
            repl
        }
        JsProgress::Failed { error, .. } => panic!("{}", error.summary()),
        JsProgress::Suspended(_) => panic!("unexpected suspension"),
    }
}

#[test]
fn mutations_belong_to_one_realm() {
    let a = fresh();
    let b = fresh();
    let blank = dump(JsSessionRef::Idle(&a)).unwrap();
    let a = check(
        a,
        r"
        const key = Symbol.for('tag');
        const shared = {n: 7};
        shared.self = shared;
        Array.prototype[key] = shared;
        Object.defineProperty(Object.prototype, 'answer', {get() { return 11; }});
        Math.abs = () => 5;
        delete Array.prototype.map;
        globalThis.onlyHere = 3;
        Object.freeze(Math);
        [][key].n + ({}).answer + Math.abs(-2) + onlyHere
    ",
        26.0,
    );
    let modified = dump(JsSessionRef::Idle(&a)).unwrap();
    for repl in [a, restore(&modified)] {
        check(
            repl,
            r"
            const obj = [][Symbol.for('tag')];
            (obj.self === obj && !('map' in []) && Object.isFrozen(Math))
                ? obj.n + ({}).answer + Math.abs(-2) + onlyHere : 0
        ",
            26.0,
        );
    }
    for repl in [b, fresh(), restore(&blank)] {
        check(
            repl,
            r"
            (!('answer' in {}) && !('onlyHere' in globalThis) &&
                !(Symbol.for('tag') in []) && !Object.isFrozen(Math))
                ? [-2].map(Math.abs)[0] : 0
        ",
            2.0,
        );
    }
}
