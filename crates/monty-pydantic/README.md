# monty-pydantic

`MODULE` declares the Python exports for a statically linked worker.
Run `cargo test -p monty-pydantic` to test the validator graph, coercion and error handling without linking the interpreter.

## Ownership

`TypeAdapter<V, K>` owns a type hint and a graph of validators.
Monty supplies `Value` for `V` and an interned field name for `K`.
An index into the graph can refer to an earlier node, so a dataclass can contain a list of its own type.

The interpreter holds a reference to the adapter throughout a call.
A validation can then share the graph while a default factory or `__post_init__` runs Python.
Copies have separate graphs and retain the same Python objects.
The collector visits the hint, classes, literal choices, defaults and factories through the adapter's visitors.
The interpreter must release every in-flight graph handle before freeing the adapter.

The graph and its handles serialize in the existing adapter layout.
The cache of union labels is rebuilt on demand.
The interpreter supplies the budgeted string writer and converts live error inputs to snapshots.
The extension supplies the error catalogue, location order, context fields and display text.

## Compile-time binding

The default `monty-runtime` build includes this crate through the `pydantic` feature.
To build a CLI without Pydantic, run the following command from the workspace root.

```sh
cargo build -p monty-runtime --no-default-features --features standalone
```

Cargo unifies features across selected packages. Build the stripped worker separately from packages that enable Pydantic.
A stripped worker rejects stock snapshots and vice versa.
A custom runtime can also omit the import with `without_module("pydantic")` while keeping the code linked.

The `classes!` declaration in [src/lib.rs](src/lib.rs) supplies the Python exports, the adapter's module name and its stable identity code.
Monty's table macros use it to generate native types, constructors, boxed heap entries, readers, copy and Python dispatch.
The compiler checks the resulting matches for exhaustiveness.

The [build script](build.rs) generates a module declaration pointing at [vm/mod.rs](vm/mod.rs).
Rust compiles that source inside Monty, where it can borrow live Python objects and call private interpreter methods.
This avoids a Cargo dependency cycle. The crate and interpreter must still use matching revisions.
Use `rustfmt +nightly --edition 2024 crates/monty-pydantic/vm/mod.rs` to format the VM source.

The same declaration generates the collector’s tracing and cleanup arms.
Each payload must report every owned heap reference in `for_each_child_id` and release it in `HeapItem::py_dec_ref_ids`.
If two fields own references to the same object, both hooks must visit it twice.
The stripped build omits the adapter payload and both arms.

## Interned strings

Declare names used only by the extension in [src/strings.rs](src/strings.rs).
For example, `ParentDepth => "_parent_depth"` gives the argument binder a Rust tag and the exact Python spelling.
Reuse core tags for shared names such as `strict` and `context`.

Monty appends the extension tags to `StaticStrings` before generating its perfect hash table.
Sessions intern each name on demand. Snapshots store the text and recover the tag when loading.
A build without the extension treats its names as ordinary strings.

## Exceptions

[exceptions.rs](exceptions.rs) defines the four exception classes and two structured payloads.
Each class declares its Python name, permanent boundary code, base class and native identity.
Keep these values and the payload variant names stable across releases.

Run `make generate-extension-exceptions` after changing that file.
Commit the generated copy in `monty-types` with the source.
This lets standalone hosts build the same Rust types without linking the interpreter or creating a dependency cycle.
`make lint-rs` checks that the files agree.

The declaration generates the boundary enums and accessors, native hierarchy, identity codes,
payload clone accounting and host conversions.
The `exception_hooks!` macro in [src/lib.rs](src/lib.rs) registers the VM constructors,
class attributes, instance attributes and methods implemented in [vm/errors.rs](vm/errors.rs).
A worker built without Pydantic keeps the shared exception identities and omits these hooks.

Direct Rust callers can inspect validation details with `error.data().validation()` and user errors with
`error.data().pydantic_user()`.
The worker protocol carries the exception name, rendered message and traceback.
The Python client reconstructs the closest supported parent, following the declared bases.

## Testing

```sh
cargo test -p monty-pydantic
cargo test -p monty --features test-hooks,memory-model-checks --test extension_build --test pydantic
cargo test -p monty --test composition
cargo test -p monty --no-default-features --lib --test extension_build
```
