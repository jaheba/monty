//! ISO 8601 text for temporal snapshots, as pydantic's JSON mode writes them.
//!
//! pydantic-core formats through `speedate`'s `Display` impls: a `Z` suffix for
//! a zero offset, `+HH:MM` otherwise, fractional seconds only when the
//! microseconds are non-zero, and durations as `P1DT1H0.0005S`.

use std::fmt::Write;

pub(crate) use monty_pydantic::timedelta;
use monty_types::{MontyDate, MontyDateTime, MontyTime};

use crate::types::time::TimeSpec;

/// `YYYY-MM-DD`.
pub(crate) fn date(date: &MontyDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

/// `YYYY-MM-DDTHH:MM:SS[.ffffff][Z|±HH:MM]`.
pub(crate) fn datetime(dt: &MontyDateTime) -> String {
    let mut out = format!("{:04}-{:02}-{:02}T", dt.year, dt.month, dt.day);
    clock(
        &mut out,
        dt.hour,
        dt.minute,
        dt.second,
        dt.microsecond,
        dt.offset_seconds,
    );
    out
}

/// `HH:MM:SS[.ffffff][Z|±HH:MM]`.
pub(crate) fn time(time: &MontyTime) -> String {
    let mut out = String::new();
    clock(
        &mut out,
        time.hour,
        time.minute,
        time.second,
        time.microsecond,
        time.offset_seconds,
    );
    out
}

/// The time of day and offset shared by [`datetime`] and [`time`]: the clock
/// as `isoformat()` writes it, then pydantic's offset, which differs from
/// CPython's in writing `Z` for zero and never the offset's seconds.
fn clock(out: &mut String, hour: u8, minute: u8, second: u8, microsecond: u32, offset_seconds: Option<i32>) {
    TimeSpec::Auto.write_clock(out, u32::from(hour), u32::from(minute), u32::from(second), microsecond);
    match offset_seconds {
        Some(0) => out.push('Z'),
        Some(offset) => {
            let sign = if offset < 0 { '-' } else { '+' };
            let total_minutes = offset.unsigned_abs() / 60;
            write!(out, "{sign}{:02}:{:02}", total_minutes / 60, total_minutes % 60)
                .expect("writing to String cannot fail");
        }
        None => {}
    }
}
