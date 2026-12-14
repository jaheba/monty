//! Static declarations shared by the interpreter and trusted Rust extensions.
//! These are linked into a worker and never sent over the host protocol.

use crate::{CallArgs, MontyException, MontyObject};

/// A named value in a native module.
#[derive(Clone, Copy)]
pub enum Export {
    /// Synchronous, in-process Rust code. The callback borrows an argument graph and returns an owned result.
    Function(fn(&CallArgs) -> Result<MontyObject, MontyException>),
    /// An interned string constant.
    Str(&'static str),
    /// A native class or exception.
    Class(&'static str),
}

/// An immutable, top-level Python module.
#[derive(Clone, Copy)]
pub struct ModuleDef {
    name: &'static str,
    exports: &'static [(&'static str, Export)],
}

impl ModuleDef {
    /// Declare a module. Use in a constant to diagnose collisions at build time.
    ///
    /// # Panics
    /// Names must be ASCII identifiers, and exports unique within a module.
    #[must_use]
    pub const fn new(name: &'static str, exports: &'static [(&'static str, Export)]) -> Self {
        assert!(identifier(name), "invalid native module name");
        let mut i = 0;
        while i < exports.len() {
            assert!(identifier(exports[i].0), "invalid native export name");
            let mut j = 0;
            while j < i {
                assert!(!same(exports[i].0, exports[j].0), "duplicate native export");
                j += 1;
            }
            i += 1;
        }
        Self { name, exports }
    }

    /// The top-level Python import name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        self.name
    }

    /// Public and private attributes in declaration order.
    #[must_use]
    pub const fn exports(self) -> &'static [(&'static str, Export)] {
        self.exports
    }
}

const fn identifier(name: &str) -> bool {
    let bytes = name.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if !(c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())) {
            return false;
        }
        i += 1;
    }
    i > 0
}

/// Compare names during constant evaluation.
#[doc(hidden)]
#[must_use]
pub const fn same(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a.as_bytes()[i] != b.as_bytes()[i] {
            return false;
        }
        i += 1;
    }
    true
}
