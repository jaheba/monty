# monty-runtime

The `monty` command-line binary for the
[Monty](https://github.com/pydantic/monty) sandbox.

```bash
cargo install monty-runtime
```

```console
$ monty -c "print('hello world')"
hello world
```

## Usage

- `monty` — start an interactive REPL
- `monty file.py` — run a Python file
- `monty -c "<code>"` — run a program passed as a string (like `python -c`)
- `-i` / `--interactive` — run the file or `-c` program in a REPL session
  (like `python -i`)
- `-t` / `--type-check` — type check (powered by [ty](https://docs.astral.sh/ty/))
  before executing
- `-m` / `--mount /host/path::/virtual/path[::mode[::write_limit_bytes]]` —
  mount a host directory into the sandbox (`ro`, `rw`, or `overlay`)
- `--max-memory 10MB`, `--max-feed-duration 0.5`, `--max-turn-duration`,
  `--max-recursion-depth`,
  `--gc-interval`, `--max-suspensions` — sandbox resource limits

## Features

- `pydantic` (default) includes the native Pydantic module and validators.
  Use `--no-default-features --features pydantic` for a subprocess-only worker with Pydantic.
- `standalone` (default) — the `monty <file>` / `-c` / REPL path and its
  terminal stack (`rustyline`, `anstream`, `anstyle`). Without it the binary
  serves `monty subprocess` alone, which is all a pool ever spawns; the flags
  still parse, but anything other than `subprocess` is refused.
- `telemetry` — see below. Implies `standalone`, since it only instruments that
  path.

## Observability

Behind the `telemetry` feature, off by default because its exporter links MBs
of TLS that `monty subprocess` — which never exports — would otherwise carry.
Without it, `LOGFIRE_TOKEN` is ignored.

Built with `--features telemetry`, standalone CLI runs configure the Rust
Logfire SDK when `LOGFIRE_TOKEN` is set. The SDK also honors standard
OpenTelemetry exporter and resource environment variables. The CLI owns the SDK
lifecycle and flushes it before exiting.

`monty subprocess` deliberately ignores telemetry environment configuration:
worker processes are instrumented by their pool, avoiding duplicate
exporters and keeping credentials out of sandbox workers.

## Worker mode

`monty subprocess` runs the binary as a wire-protocol worker: framed protobuf
requests on stdin, framed events on stdout (see the
[`monty-proto`](https://crates.io/crates/monty-proto) crate). This is how the
[`monty-pool`](https://crates.io/crates/monty-pool) crate — and through it the
[`pydantic-monty`](https://pypi.org/project/pydantic-monty/) and
[`@pydantic/monty`](https://www.npmjs.com/package/@pydantic/monty) packages —
runs Monty with crash isolation. It is meant to be driven by a client,
not by hand.

The binary runs under the
[`monty-alloc`](https://crates.io/crates/monty-alloc) global allocator, which
provides the session's soft-limit usage and enforces a higher hard ceiling.
Crossing the soft limit raises `MemoryError` at an interpreter checkpoint;
crossing the hard limit exits with a dedicated status the client can classify.

## Building a custom worker

The [composed example](examples/composed.rs) builds a CLI and worker with a fixed seed,
a Rust implementation of `time.time()` and no `eval` or `exec` builtins. From the workspace root, run

```sh
cargo run -p monty-runtime --example composed -- -c 'import random, time; print(random.random(), time.time())'
```

A worker binary installs `monty_runtime::LimitedAllocator` as its global allocator,
calls `RUNTIME.install("my-worker-v1")` once at startup and enters `monty_runtime::main()`.
The same binary accepts `subprocess`. Pass its path to Rust's `PoolConfig::subprocess(path)`
or Python's `Monty(binary_path=path)`. Every checkout in that worker uses the same
definition. Each session has its own modules, class instances and random state.

```rust
use monty::runtime::{PYDANTIC, RuntimeDef};
use monty_types::BuiltinsFunctions;

const RUNTIME: RuntimeDef = RuntimeDef::minimal()
    .with_standard_module("math")
    .with_module(PYDANTIC)
    .without_builtin(BuiltinsFunctions::Eval)
    .without_builtin(BuiltinsFunctions::Exec);
```

`standard()` includes all modules compiled into this worker. `minimal()` keeps the
language builtins and omits bundled imports. Include dependencies explicitly.
The `os` module controls both path aliases. Removing a module prevents fallback
to a host module of the same name. Unrelated host modules and callbacks are
still available. These options control imports and builtin functions only.
They leave internal annotation evaluation, host capabilities and type checker
stubs unchanged.

An extension crate depends on `monty-types` and exports a constant
`monty_types::extension::ModuleDef`. Use `with_module` for a new top-level name
or `replace_module` for an existing one. A replacement supplies the whole module.
Duplicate exports and module collisions fail constant evaluation. Functions
receive `&CallArgs` and return `Result<MontyObject, MontyException>`.
[monty-pydantic](../monty-pydantic/README.md) shows how a class declaration generates
the heap and native type tables. Its VM source compiles inside Monty and uses private APIs.
Build the CLI without it using `cargo build -p monty-runtime --no-default-features --features standalone`.
The two builds use separate snapshot formats.

`with_fixed_seed(42)` overrides the session's random start. Unseeded instances
draw from a separate deterministic stream. Explicit seeds, reseeding and
`setstate` raise `PermissionError`. Other sources of time and entropy have
their own policies.

Only link trusted Rust. It runs with worker privileges and must bound work and
allocation for hostile inputs. Monty checks memory and time before and after a
callback. The worker allocator covers ordinary Rust heap allocations. Other
allocators and thread stacks fall outside it. A blocking callback can require
the pool's process timeout. Avoid mutable global state across checkouts.

Custom snapshots require the same build tag. Change it whenever changing the
runtime definition, export order or extension semantics. A tag identifies a
compatible build. Only load unmodified snapshots from a trusted producer.

## PyPI packaging (`pydantic-monty-runtime`)

The binary is also packaged for PyPI as
[`pydantic-monty-runtime`](https://pypi.org/project/pydantic-monty-runtime/), the same
way `uv` and `ruff` package theirs: installing the wheel places the compiled
binary in the environment's scripts directory. It exists so that
`pydantic-monty-client` can find a `monty` binary without any manual setup, and
is pulled in automatically by the `pydantic-monty` metapackage — you normally
don't install it directly.

Those wheels carry `README.md` instead of this file, since the cargo features
and crate links below mean nothing to someone installing from PyPI.

## Monty crates

- [`monty`](https://crates.io/crates/monty) — the core interpreter: Python parser, bytecode VM, and sandbox.
- [`monty-types`](https://crates.io/crates/monty-types) — the shared boundary data types (values, exceptions, OS calls, resource limits) hosts use without linking the interpreter.
- [`monty-fs`](https://crates.io/crates/monty-fs) — host-side filesystem mounts: maps virtual sandbox paths to real host directories.
- [`monty-runtime`](https://crates.io/crates/monty-runtime) — the `monty` binary: REPL, file runner, and subprocess worker mode. **this crate**
- [`monty-pool`](https://crates.io/crates/monty-pool) — an elastic pool of crash-isolated `monty` worker subprocesses.
- [`monty-proto`](https://crates.io/crates/monty-proto) — the protobuf wire protocol spoken between clients and workers.
- [`monty-type-checking`](https://crates.io/crates/monty-type-checking) — type checking of sandboxed code, powered by [ty](https://docs.astral.sh/ty/).
- [`monty-typeshed`](https://crates.io/crates/monty-typeshed) — the trimmed typeshed stubs describing the stdlib subset Monty implements.
- [`monty-macros`](https://crates.io/crates/monty-macros) — the proc macros behind `monty`'s argument parsing.
