//! Names used exclusively by the Pydantic bindings, including the keyword
//! tags emitted by FromArgs. Shared names such as `strict` come from Monty.

/// Append the module's dispatch tags to the interpreter's static string table.
#[doc(hidden)]
#[macro_export]
macro_rules! static_strings {
    ($consumer:ident $($args:tt)*) => {
        $consumer! {
            [
                ByAlias => "by_alias",
                ByName => "by_name",
                Code => "code",
                Config => "config",
                DumpJson => "dump_json",
                DumpPython => "dump_python",
                ErrorCount => "error_count",
                Exclude => "exclude",
                ExcludeComputedFields => "exclude_computed_fields",
                ExcludeDefaults => "exclude_defaults",
                ExcludeNone => "exclude_none",
                ExcludeUnset => "exclude_unset",
                ExperimentalAllowPartial => "experimental_allow_partial",
                Extra => "extra",
                Fallback => "fallback",
                FromAttributes => "from_attributes",
                FromExceptionData => "from_exception_data",
                HideInput => "hide_input",
                Include => "include",
                IncludeContext => "include_context",
                IncludeInput => "include_input",
                IncludeUrl => "include_url",
                Input => "input",
                InputType => "input_type",
                Instance => "instance",
                JsonSchema => "json_schema",
                LineErrors => "line_errors",
                Loc => "loc",
                Message => "message",
                Msg => "msg",
                ParentDepth => "_parent_depth",
                PolymorphicSerialization => "polymorphic_serialization",
                Pydantic => "pydantic",
                PydanticSchemaGenerationError => "PydanticSchemaGenerationError",
                PydanticSerializationError => "PydanticSerializationError",
                PydanticUserError => "PydanticUserError",
                RoundTrip => "round_trip",
                SerializeAsAny => "serialize_as_any",
                TypeAdapter => "TypeAdapter",
                TypeKey => "type",
                Url => "url",
                ValidateJson => "validate_json",
                ValidatePython => "validate_python",
                ValidateStrings => "validate_strings",
                ValidationError => "ValidationError",
                Warnings => "warnings",
            ]
            $($args)*
        }
    };
}
