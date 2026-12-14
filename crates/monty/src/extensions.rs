//! Generate the native type, constructor, identity and heap tables together.
#[cfg(feature = "pydantic")]
macro_rules! extension_classes {
    ($($args:tt)*) => { monty_pydantic::classes! { $($args)* } };
}

#[cfg(not(feature = "pydantic"))]
macro_rules! extension_classes {
    ($consumer:ident $($args:tt)*) => {
        $consumer! { [] [] $($args)* }
    };
}

#[cfg(feature = "pydantic")]
macro_rules! extension_strings {
    ($($args:tt)*) => { monty_pydantic::static_strings! { $($args)* } };
}

#[cfg(not(feature = "pydantic"))]
macro_rules! extension_strings {
    ($consumer:ident $($args:tt)*) => { $consumer! { [] $($args)* } };
}

// Host exception identities remain available when the worker omits the module.
// Only a linked extension contributes operations on live Python values.
#[cfg(feature = "pydantic")]
macro_rules! exception_hooks {
    ($($args:tt)*) => { monty_pydantic::exception_hooks! { $crate $($args)* } };
}

#[cfg(not(feature = "pydantic"))]
macro_rules! exception_hooks {
    ($consumer:ident $($args:tt)*) => { $consumer! { [] [] [] [] $($args)* } };
}

macro_rules! register_types {
    ($classes:tt $exports:tt $($core:tt)*) => {
        monty_types::extension_exceptions! { register_exception_types $classes $($core)* }
    };
}

macro_rules! register_exception_types {
    ([$($exc:ident($qualified:literal, $code:literal, $base:ident, $identity:literal)),*]
     $payloads:tt [$($class:ident($name:literal, $module:literal, $id:literal)),*] $($core:tt)*) => {
        native_types! {
            $($core)*
            $($exc($qualified, $base).exc(ExcType::$exc),)*
            $($class($name).module($module).ctor(Constructor::Value($crate::types::$class::init)),)*
        }
    };
}

macro_rules! identity_codes {
    ($classes:tt $exports:tt $($args:tt)*) => {
        monty_types::extension_exceptions! { exception_codes $classes $($args)* }
    };
}

macro_rules! exception_codes {
    ([$($exc:ident($qualified:literal, $code:literal, $base:ident, $identity:literal)),*]
     $payloads:tt [$($class:ident($name:literal, $module:literal, $id:literal)),*] $value:expr, $($arms:tt)*) => {
        match $value { $($arms)* $(Self::$exc => $identity,)* $(Self::$class => $id,)* }
    };
}

macro_rules! register_payloads {
    ([$($class:ident($name:literal, $module:literal, $id:literal)),*] [$($exc:ident),*] $consumer:ident $($core:tt)*) => {
        $consumer! { $($core)* $($class(boxed $crate::types::$class),)* }
    };
}

// Emit extension arms before the core arms, including the collector's leaf fallback.
// Tracing and release must visit the same edges with the same multiplicities.
macro_rules! dispatch_extensions {
    ([$($class:ident $info:tt),*] $exceptions:tt $kind:ident, $source:expr, |$item:ident| $body:expr, $($arms:tt)*) => {
        match $source {
            $($kind::$class($item) => $body,)*
            $($arms)*
        }
    };
}

macro_rules! payload_types {
    ([$($class:ident $info:tt),*] $exceptions:tt $value:expr, $($arms:tt)*) => {
        match $value {
            $(Self::$class(_) => Type::$class,)*
            $($arms)*
        }
    };
}

// Extension instances have no corresponding host type on the wire.
macro_rules! host_types {
    ([$($class:ident $info:tt),*] $exceptions:tt $value:expr, $($arms:tt)*) => {
        match $value { $(Type::$class => return None,)* $($arms)* }
    };
}
