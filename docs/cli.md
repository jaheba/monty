# Command Line

The `monty` binary runs Python files and gives you an interactive REPL, with the same sandbox, resource limits and type
checking the libraries use.
It is the fastest way to see what the sandbox does with a piece of code.

It ships with `pydantic-monty` (through the [`pydantic-monty-runtime`](https://pypi.org/project/pydantic-monty-runtime/)
dependency), or you can build it with `cargo build -p monty-runtime`.

```console
$ monty -c "print('hello world')"
hello world
```

## Usage

| Invocation          | What it does                                       |
| ------------------- | -------------------------------------------------- |
| `monty`             | Start an interactive REPL                          |
| `monty file.py`     | Run a Python file                                  |
| `monty -c "<code>"` | Run a program passed as a string, like `python -c` |

## Flags

| Flag                    | Meaning                                                                                                                                    |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------ |
| `-i`, `--interactive`   | Run the file or `-c` program, then drop into a REPL, like `python -i`                                                                      |
| `-t`, `--type-check`    | [Type check](type-checking.md) before executing                                                                                            |
| `--type-check-format`   | Diagnostic format: `full` (default), `concise`, `json`, `github` and the other ty formats                                                  |
| `-m`, `--mount`         | Mount a host directory into the sandbox (see below)                                                                                        |
| `--cwd`                 | The sandbox's virtual working directory (default: the first mount, else `/`)                                                               |
| `--max-feed-duration`   | Maximum execution time per feed, in seconds, e.g. `0.5`; only the REPL feeds more than once                                                |
| `--max-turn-duration`   | Maximum execution time between host round trips, in seconds                                                                                |
| `--max-memory`          | Maximum heap memory, e.g. `1024`, `512KB`, `10MB`, `1GB`                                                                                   |
| `--max-recursion-depth` | Maximum call-stack depth (default 1000)                                                                                                    |
| `--gc-interval`         | Run garbage collection every N allocations                                                                                                 |
| `--max-suspensions`     | Maximum suspensions serviced, per run or across a whole interactive session (default 1000); [what counts](resource-limits.md#suspensions)  |
| `--max-sleep`           | Longest wait a `time.sleep()` or `asyncio.sleep()` performs, in seconds; longer sleeps are cut short (default 10, `inf` for no limit)      |
| `--max-total-sleep`     | Maximum cumulative host wait for those sleeps, in seconds; a sleep that would go past it is refused (off unless given, `inf` for no limit) |
| `--version`             | Print the version                                                                                                                          |

See [resource limits](resource-limits.md) for what the limits actually bound.

## Mounts

```text
-m /host/path::/virtual/path[::mode[::write_limit_bytes]]
```

The separator is `::` rather than `:` so Windows drive letters stay unambiguous.

`mode` is `ro` (read-only, the default), `rw` (read-write) or `overlay` (in-memory overlay).
`write_limit_bytes` is optional and applies to the write modes.

```console
$ monty -m ./data::/data::ro -c "from pathlib import Path; print(Path('/data').iterdir())"
```

Repeat `-m` for several mounts; they must have distinct virtual paths and disjoint host directories, or `monty` exits
before running anything.
Without a mount, the sandbox has no filesystem at all.
See [filesystem access](filesystem.md).

CLI mounts always use the default per-mount memory limit, [`DEFAULT_MEMORY_USAGE_LIMIT`](api/rust/monty-fs.md#default_memory_usage_limit); there is no flag to change it.

The sandbox's [working directory](filesystem.md#working-directory) defaults to the first mount's virtual path, so
`monty -m ./data::/data script.py` runs with `os.getcwd() == '/data'` and `__file__ == '/data/script.py'`; `--cwd`
picks another absolute virtual path.
Only the file argument's name is used, so `monty ./scripts/run.py` and `monty /abs/run.py` both give
`__file__ == '/data/run.py'`; the host directory never reaches the sandbox.
An `import` of a module the sandbox does not bundle runs `<cwd>/name/__init__.py`, else `<cwd>/name.py`, from the mounts
(see [importing modules](filesystem.md#importing-modules)), and raises `ModuleNotFoundError` when neither exists.
`--type-check` reads these files before executing the script; see [imports from mounted files](type-checking.md#imports-from-mounted-files).

## The clock, sleeping and entropy

`date.today()`, `datetime.now()` and `time.localtime()` read the machine's clock in UTC; `astimezone()` and `time.tzname` also report that zone; `time.time()`, `time.monotonic()` and `time.perf_counter()` all read it as Unix epoch seconds.
`time.process_time()` is always `0.0`.
`--max-sleep` caps each `time.sleep()` and `asyncio.sleep()` at ten seconds by default (`inf` removes the cap).
`--max-total-sleep` optionally bounds their cumulative duration.
Both limits apply to scripts, `-c` and the REPL, with or without mounts.
Unseeded random generators use system entropy.
To freeze the clock or configure random seeds, use the [session options](security.md#the-clock) in Rust or the pools;
the CLI has no flags for them.

```console
$ monty -c "from datetime import datetime; print(datetime.now())"
2026-09-03 21:02:32.871568
```

The CLI has no `os.urandom()` handler.
It raises `NotImplementedError: OS function 'os.urandom' not implemented with standard execution`, or
`RuntimeError: 'os.urandom' is not supported in this environment` when mounts or `--max-total-sleep` require a host loop.
See [`limitations/datetime.md`](https://github.com/pydantic/monty/blob/main/limitations/datetime.md),
[`limitations/time.md`](https://github.com/pydantic/monty/blob/main/limitations/time.md) and
[`limitations/random.md`](https://github.com/pydantic/monty/blob/main/limitations/random.md).

## Worker mode

`monty subprocess` runs the binary as a wire-protocol worker: framed protobuf requests on stdin, framed events on stdout.
This is how [`monty-pool`](https://crates.io/crates/monty-pool) — and through it the Python and JavaScript packages —
runs Monty with crash isolation.

It is meant to be driven by a client, not by hand.
The worker reads session options from the protocol and rejects normal execution flags.
Its one flag, `--prewarm-type-checker`, has the worker build a type checker with the builtins resolved at startup and between sessions,
so a session's first type check skips that work, at about 6 MiB per worker.
A request arriving mid-build waits for it.
`monty-pool` passes it to subprocess workers when [`PoolConfig::prewarm_type_checker`](api/rust/monty-pool.md#poolconfig) is set.

## Linking native extensions

The default build includes the Rust implementation of Pydantic.
To omit its validators and classes, build the CLI with
`cargo build -p monty-runtime --no-default-features --features standalone`.
This build and the default worker cannot load each other's snapshots.

Build a custom binary to add Rust modules, replace a bundled module or remove builtin functions.
The [composed example](https://github.com/pydantic/monty/blob/main/crates/monty-runtime/examples/composed.rs)
replaces the entire `time` module with a single function, fixes the random seed at 42 and removes `eval` and `exec`.
Run it from the workspace root with

```sh
cargo run -p monty-runtime --example composed -- -c 'import random, time; print(random.random(), time.time())'
```

The example prints `0.6394267984578837 0.0`.
Calling `random.seed()` or restoring a generator with `setstate()` raises `PermissionError` in this build.
The stock CLI keeps its usual clock and entropy settings.

The same definition applies to the CLI, the REPL and every checkout in the worker.
Pass the binary path to [`PoolConfig::subprocess`](api/rust/monty-pool.md#poolconfig) in Rust
or [`Monty(binary_path=...)`][pydantic_monty.Monty] in Python.
Use separate pools for different definitions.
Restore [snapshots](snapshots.md) only with a compatible worker and the same build tag.

Only link Rust code you trust with the worker's privileges.
A native function can access the host directly and can block until the pool times out.
See [building a custom worker](https://github.com/pydantic/monty/blob/main/crates/monty-runtime/README-crate.md#building-a-custom-worker)
for the module API and resource limits.
