//! Pydantic error locations, messages and user error payloads.
use std::{
    fmt::{self, Write},
    rc::Rc,
};

use monty_types::{
    LocItem, MontyObject, PydanticUserErrorData, ResourceError, ResourceTracker, ValidationErrorData,
    ValidationLineError,
    unstable::{self, MontyNode},
};

use crate::catalogue::ErrorType;

/// The documentation link every line error ends with, for the pydantic
/// version whose messages the catalogue copies.
pub const ERROR_URL_PREFIX: &str = "https://errors.pydantic.dev/2.14/v/";

/// The documentation link a `PydanticUserError` with a `code` ends with.
const USER_ERROR_URL_PREFIX: &str = "https://errors.pydantic.dev/2.14/u/";

/// The fixed `code` of `PydanticSchemaGenerationError`.
pub const SCHEMA_GENERATION_CODE: &str = "schema-for-unknown-type";

/// One failure found during validation, before it is snapshotted.
///
/// Owns `input`: a reference to the failing value, released by `drop_with`
/// or consumed when the exception is raised. `loc` is innermost-first while
/// the error climbs out of the validators and reversed when raised.
#[derive(Debug)]
#[must_use]
pub struct LineError<V> {
    pub error_type: ErrorType,
    pub loc: Vec<PendingLoc>,
    pub input: V,
}

/// A location step held while collecting errors. Union labels share their schema text.
#[derive(Debug)]
pub enum PendingLoc {
    Item(LocItem),
    UnionMember(Rc<String>),
}

impl PendingLoc {
    fn text_len(&self) -> usize {
        match self {
            Self::Item(LocItem::Index(_)) => 0,
            Self::Item(LocItem::Key(key)) => key.len(),
            Self::UnionMember(name) => name.len(),
        }
    }

    #[must_use]
    pub fn materialize(&self) -> LocItem {
        match self {
            Self::Item(item) => item.clone(),
            Self::UnionMember(name) => LocItem::Key(name.as_ref().clone()),
        }
    }
}

impl<V> LineError<V> {
    /// A root-located error taking ownership of `input`.
    pub fn owned(error_type: ErrorType, input: V) -> Self {
        Self {
            error_type,
            loc: Vec::new(),
            input,
        }
    }

    /// Prefixes the location with the enclosing container's step.
    pub fn with_outer_loc(mut self, item: LocItem) -> Self {
        self.loc.push(PendingLoc::Item(item));
        self
    }

    /// Prefixes the location with a shared union member label.
    pub fn with_union_member(mut self, name: &Rc<String>) -> Self {
        self.loc.push(PendingLoc::UnionMember(Rc::clone(name)));
        self
    }

    /// Preflights large copies made before the next batched memory poll.
    pub fn check_materialization(&self, tracker: &ResourceTracker) -> Result<(), ResourceError> {
        // Context conversion, message fields and replacement buffers can coexist.
        let ctx_bytes = self.error_type.context_text_size().saturating_mul(4);
        let loc_bytes = self.loc.len().saturating_mul(size_of::<LocItem>());
        let bytes = self.loc.iter().fold(ctx_bytes.saturating_add(loc_bytes), |sum, item| {
            sum.saturating_add(item.text_len())
        });
        // Keep 64 unchecked lines below the worker's hard-limit headroom.
        if bytes >= 32 * 1024 {
            tracker.check_allocation(bytes)?;
        }
        Ok(())
    }

    /// Replaces the error type, keeping the location and input.
    pub fn with_type(mut self, error_type: ErrorType) -> Self {
        self.error_type = error_type;
        self
    }
}

/// `str(exc)`: the count line, then each line error as `pretty_line` renders it.
///
/// Built under the tracker and polled per line, since a `from_exception_data`
/// call can supply any number of lines.
///
/// The writer must retain any formatting failure for its caller to check after the last line.
pub fn write_display(
    data: &ValidationErrorData,
    hide_input: bool,
    tracker: &ResourceTracker,
    out: &mut impl Write,
) -> Result<(), ResourceError> {
    let count = data.line_errors.len();
    let plural = if count == 1 { "" } else { "s" };
    let _ = writeln!(out, "{count} validation error{plural} for {}", data.title);
    for (index, line) in data.line_errors.iter().enumerate() {
        tracker.check_time_every(index)?;
        if index > 0 {
            let _ = out.write_char('\n');
        }
        pretty_line(out, line, hide_input);
    }
    Ok(())
}

/// One line error in `str(exc)`'s layout: the dotted location on its own
/// line, the message with its type, input and input type, then the URL.
fn pretty_line(out: &mut impl Write, line: &ValidationLineError, hide_input: bool) {
    if !line.loc.is_empty() {
        for (index, item) in line.loc.iter().enumerate() {
            if index != 0 {
                let _ = out.write_char('.');
            }
            match item {
                LocItem::Key(key) if key.contains('.') => {
                    let _ = write!(out, "`{key}`");
                }
                LocItem::Key(key) => {
                    let _ = out.write_str(key);
                }
                LocItem::Index(index) => {
                    let _ = write!(out, "{index}");
                }
            }
        }
        let _ = out.write_char('\n');
    }
    let _ = out.write_str("  ");
    let _ = out.write_str(&line.msg);
    let _ = out.write_str(" [type=");
    let _ = out.write_str(&line.error_type);
    if !hide_input && line.error_type != "default_factory_not_called" {
        let _ = out.write_str(", input_value=");
        let mut repr = TruncatedRepr::default();
        let shortened = shorten_leaf(&line.input);
        // Writing into `TruncatedRepr` never fails.
        let _ = shortened
            .as_ref()
            .unwrap_or(&line.input)
            .as_ref()
            .write_unmarked_repr(&mut repr);
        repr.finish(out);
        let _ = out.write_str(", input_type=");
        let _ = out.write_str(&line.input_type_name);
    }
    let _ = out.write_char(']');
    let _ = out.write_str("\n    For further information visit ");
    let _ = out.write_str(ERROR_URL_PREFIX);
    let _ = out.write_str(&line.error_type);
}

/// A long `str` or `bytes` input cut to its two ends, so `str(exc)` need not
/// render a huge repr only to keep 50 bytes of it; `None` for anything else.
///
/// The middle keeps one of each quote the whole value holds, so the repr picks
/// the same quote character; `TruncatedRepr` then cuts that middle away.
fn shorten_leaf(input: &MontyObject) -> Option<MontyObject> {
    const KEEP: usize = 64;
    match unstable::node(input.as_ref()) {
        MontyNode::String(text) if text.len() > 4 * KEEP => {
            let head = &text[..ceil_char_boundary(text, KEEP)];
            let tail = &text[floor_char_boundary(text, text.len() - KEEP)..];
            let quotes = ['\'', '"'].into_iter().filter(|&quote| text.contains(quote));
            Some(MontyObject::string(
                head.chars().chain(quotes).chain(tail.chars()).collect::<String>(),
            ))
        }
        MontyNode::Bytes(bytes) if bytes.len() > 4 * KEEP => {
            let middle: Vec<u8> = b"'\"".iter().copied().filter(|quote| bytes.contains(quote)).collect();
            Some(MontyObject::bytes(
                [&bytes[..KEEP], &middle, &bytes[bytes.len() - KEEP..]].concat(),
            ))
        }
        _ => None,
    }
}

/// Collects a `repr()` as `str(exc)` shows it, whole up to [`Self::MAX_LEN`]
/// bytes, else its two ends around `...`, keeping only the ends of a huge input.
#[derive(Default)]
struct TruncatedRepr {
    /// The first bytes written, enough to hold a repr that needs no cut.
    head: String,
    /// The last bytes written, starting on a char boundary.
    tail: String,
    /// Bytes written in all.
    len: usize,
}

impl TruncatedRepr {
    /// pydantic's limit on an `input_value` before it is cut.
    const MAX_LEN: usize = 50;
    /// Bytes `tail` keeps: the kept end plus room to reach a char boundary.
    const TAIL_LEN: usize = 32;
    /// Size `tail` grows to before it is trimmed back, so trimming is rare.
    const TAIL_TRIM_AT: usize = 4096;

    /// Appends the repr, cut in the middle if it is over [`Self::MAX_LEN`].
    fn finish(self, out: &mut impl Write) {
        if self.len <= Self::MAX_LEN {
            let _ = out.write_str(&self.head);
        } else {
            let mid = Self::MAX_LEN.div_ceil(2);
            let _ = out.write_str(&self.head[..floor_char_boundary(&self.head, mid)]);
            let _ = out.write_str("...");
            let tail_start = self.len - self.tail.len();
            let cut = (self.len - (mid - 1)) - tail_start;
            let _ = out.write_str(&self.tail[ceil_char_boundary(&self.tail, cut)..]);
        }
    }
}

impl fmt::Write for TruncatedRepr {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.len += s.len();
        if self.head.len() <= Self::MAX_LEN {
            let room = Self::MAX_LEN + 1 - self.head.len();
            self.head.push_str(&s[..ceil_char_boundary(s, room.min(s.len()))]);
        }
        if s.len() >= Self::TAIL_LEN {
            self.tail.clear();
            self.tail
                .push_str(&s[floor_char_boundary(s, s.len() - Self::TAIL_LEN)..]);
        } else {
            self.tail.push_str(s);
            if self.tail.len() > Self::TAIL_TRIM_AT {
                let start = floor_char_boundary(&self.tail, self.tail.len() - Self::TAIL_LEN);
                self.tail.drain(..start);
            }
        }
        Ok(())
    }
}

/// The largest char boundary at or below `index`.
fn floor_char_boundary(text: &str, index: usize) -> usize {
    (0..=index).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0)
}

/// The smallest char boundary at or above `index`.
fn ceil_char_boundary(text: &str, index: usize) -> usize {
    (index..=text.len())
        .find(|&i| text.is_char_boundary(i))
        .unwrap_or(text.len())
}

/// Render the exception message and preserve the original attributes.
#[must_use]
pub fn user_error(message: String, code: Option<String>) -> (String, PydanticUserErrorData) {
    let text = match &code {
        Some(code) => format!("{message}\n\nFor further information visit {USER_ERROR_URL_PREFIX}{code}"),
        None => message.clone(),
    };
    let data = PydanticUserErrorData { message, code };
    (text, data)
}
