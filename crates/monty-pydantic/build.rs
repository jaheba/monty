//! Rust resolves a module path relative to the consumer. Emit the provider's
//! source path so this works with both workspace and packaged dependencies.
use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    let source = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("vm/mod.rs");
    let source = source
        .to_str()
        .expect("Rust module paths must be UTF-8")
        .escape_default();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(
        out.join("bindings.rs"),
        format!(
            r#"
#[doc(hidden)]
#[macro_export]
macro_rules! bind_module {{
    () => {{
        #[path = "{source}"]
        pub(crate) mod pydantic;
    }};
}}
"#
        ),
    )
}
