//! Lax coercions shared by the Python and JSON inputs: text to numbers and
//! booleans, and text or timestamps to temporal values, with pydantic-core's
//! rules (`input/shared.rs` and `input/datetime.rs`) and error types.
//!
//! Each helper returns the catalogue error type on failure rather than a
//! `ValError`, since only the caller holds the input to attach it to.

use monty_pydantic::coerce::{self, Digits};
pub(crate) use monty_pydantic::coerce::{float_as_int, int_as_bool, str_as_bool, str_as_float};
use num_bigint::BigInt;
use speedate::{
    Date as SpeedDate, DateConfig, DateTime as SpeedDateTime, DateTimeConfig, Duration,
    MicrosecondsPrecisionOverflowBehavior, ParseError, Time as SpeedTime, TimeConfig,
};
use strum::EnumMessage;

use crate::{
    bytecode::VM,
    exception_private::RunResult,
    heap::{Heap, HeapData},
    modules::pydantic::catalogue::ErrorType,
    types::{LongInt, date as date_type, datetime as datetime_type, time as time_type, timedelta as timedelta_type},
    value::Value,
};

/// Materialize a parsed integer on the sandbox heap.
pub(crate) fn str_as_int(text: &str, heap: &Heap) -> Result<Value, ErrorType> {
    coerce::str_as_int(text).map(|digits| match digits {
        Digits::Small(value) => Value::Int(value),
        Digits::Big(value) => bigint_value(value, heap),
    })
}

/// A big integer as a value, small when it fits `i64`.
pub(crate) fn bigint_value(value: BigInt, heap: &Heap) -> Value {
    match i64::try_from(&value) {
        Ok(small) => Value::Int(small),
        Err(_) => Value::Ref(heap.allocate(HeapData::LongInt(LongInt::new(value)))),
    }
}

/// `speedate`'s wording for a failed parse, as pydantic's messages quote it.
fn parse_error_text(err: &ParseError) -> String {
    err.get_documentation().unwrap_or_default().to_owned()
}

/// Microseconds past six digits are truncated, pydantic's default.
fn time_config() -> TimeConfig {
    TimeConfig {
        microseconds_precision_overflow_behavior: MicrosecondsPrecisionOverflowBehavior::Truncate,
        unix_timestamp_offset: Some(0),
    }
}

fn datetime_config() -> DateTimeConfig {
    DateTimeConfig {
        timestamp_unit: speedate::TimestampUnit::default(),
        time_config: time_config(),
    }
}

/// Text as a `date`.
pub(crate) fn bytes_as_date(bytes: &[u8], heap: &Heap) -> Result<Value, ErrorType> {
    match SpeedDate::parse_bytes_with_config(bytes, &DateConfig::builder().build()) {
        Ok(date) => date_value(date, heap),
        Err(err) => Err(ErrorType::DateParsing {
            error: parse_error_text(&err),
        }),
    }
}

/// Text as a parsed `time`, for [`time_value`] once the text's borrow is released:
/// building the value needs the VM, which the text may be borrowed from.
pub(crate) fn parse_time(bytes: &[u8]) -> Result<SpeedTime, ErrorType> {
    SpeedTime::parse_bytes_with_config(bytes, &time_config()).map_err(|err| ErrorType::TimeParsing {
        error: parse_error_text(&err),
    })
}

/// Text as a parsed `datetime`, for [`datetime_value`]; see [`parse_time`].
pub(crate) fn parse_datetime(bytes: &[u8]) -> Result<SpeedDateTime, ErrorType> {
    SpeedDateTime::parse_bytes_with_config(bytes, &datetime_config()).map_err(|err| ErrorType::DatetimeParsing {
        error: parse_error_text(&err),
    })
}

/// Text as a `timedelta`: ISO 8601 durations and `HH:MM:SS` forms.
///
/// Like the other duration coercions, the outer error is the `OverflowError`
/// pydantic raises (not reports) for a duration `timedelta` cannot hold.
pub(crate) fn bytes_as_timedelta(bytes: &[u8], heap: &Heap) -> RunResult<Result<Value, ErrorType>> {
    match Duration::parse_bytes_with_config(bytes, &time_config()) {
        Ok(duration) => duration_value(&duration, heap).map(Ok),
        Err(err) => Ok(Err(ErrorType::TimeDeltaParsing {
            error: parse_error_text(&err),
        })),
    }
}

/// A Unix timestamp (seconds, or milliseconds past `speedate`'s watershed) as a UTC `datetime`.
pub(crate) fn int_as_datetime(timestamp: i64, microseconds: u32, vm: &mut VM<'_>) -> Result<Value, ErrorType> {
    match SpeedDateTime::from_timestamp_with_config(timestamp, microseconds, &datetime_config()) {
        Ok(dt) => datetime_value(&dt, vm),
        Err(err) => Err(ErrorType::DatetimeParsing {
            error: parse_error_text(&err),
        }),
    }
}

pub(crate) fn float_as_datetime(timestamp: f64, vm: &mut VM<'_>) -> Result<Value, ErrorType> {
    if timestamp.is_nan() {
        return Err(ErrorType::DatetimeParsing {
            error: "NaN values not permitted".to_owned(),
        });
    }
    match SpeedDateTime::from_float_with_config(timestamp, &datetime_config()) {
        Ok(dt) => datetime_value(&dt, vm),
        Err(err) => Err(ErrorType::DatetimeParsing {
            error: parse_error_text(&err),
        }),
    }
}

/// Seconds since midnight as a `time`.
pub(crate) fn int_as_time(timestamp: i64, microseconds: u32, vm: &mut VM<'_>) -> Result<Value, ErrorType> {
    let seconds = match timestamp {
        t if t < 0 => {
            return Err(ErrorType::TimeParsing {
                error: "time in seconds should be positive".to_owned(),
            });
        }
        t => u32::try_from(t).unwrap_or(u32::MAX),
    };
    match SpeedTime::from_timestamp_with_config(seconds, microseconds, &time_config()) {
        Ok(time) => Ok(time_value(&time, vm)),
        Err(err) => Err(ErrorType::TimeParsing {
            error: parse_error_text(&err),
        }),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the fraction is non-negative and below a million; `int_as_time` checks the floor's sign"
)]
pub(crate) fn float_as_time(timestamp: f64, vm: &mut VM<'_>) -> Result<Value, ErrorType> {
    if timestamp.is_nan() {
        return Err(ErrorType::TimeParsing {
            error: "NaN values not permitted".to_owned(),
        });
    }
    let microseconds = timestamp.fract().abs() * 1_000_000.0;
    int_as_time(timestamp.floor() as i64, microseconds.round() as u32, vm)
}

/// Seconds as a `timedelta`; see [`bytes_as_timedelta`] for the two errors.
pub(crate) fn int_as_duration(total_seconds: i64, heap: &Heap) -> RunResult<Result<Value, ErrorType>> {
    let positive = total_seconds >= 0;
    let total_seconds = total_seconds.unsigned_abs();
    let Ok(days) = u32::try_from(total_seconds / 86400) else {
        return Ok(Err(ErrorType::TimeDeltaParsing {
            error: parse_error_text(&ParseError::DurationDaysTooLarge),
        }));
    };
    let seconds = (total_seconds % 86400) as u32;
    checked_duration_value(Duration::new(positive, days, seconds, 0), heap)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the parts are split from the absolute value, as pydantic-core does"
)]
pub(crate) fn float_as_duration(total_seconds: f64, heap: &Heap) -> RunResult<Result<Value, ErrorType>> {
    if total_seconds.is_nan() {
        return Ok(Err(ErrorType::TimeDeltaParsing {
            error: "NaN values not permitted".to_owned(),
        }));
    }
    let positive = total_seconds >= 0.0;
    let total_seconds = total_seconds.abs();
    let microsecond = total_seconds.fract() * 1_000_000.0;
    let days = (total_seconds / 86400.0) as u32;
    let seconds = total_seconds as u64 % 86400;
    checked_duration_value(
        Duration::new(positive, days, seconds as u32, microsecond.round() as u32),
        heap,
    )
}

/// A `speedate` duration, or its construction error, as a `timedelta`.
fn checked_duration_value(duration: Result<Duration, ParseError>, heap: &Heap) -> RunResult<Result<Value, ErrorType>> {
    match duration {
        Ok(duration) => duration_value(&duration, heap).map(Ok),
        Err(err) => Ok(Err(ErrorType::TimeDeltaParsing {
            error: parse_error_text(&err),
        })),
    }
}

/// A `speedate` date as a `datetime.date`; year 0 has no Python form.
fn date_value(date: SpeedDate, heap: &Heap) -> Result<Value, ErrorType> {
    date_type::from_ymd(i32::from(date.year), i32::from(date.month), i32::from(date.day))
        .map(|date| Value::Ref(heap.allocate(HeapData::Date(date))))
        .map_err(|_| ErrorType::DateParsing {
            error: year_out_of_range(date.year),
        })
}

/// The wording when `speedate` accepts year zero but Python's calendar does not.
pub(crate) const YEAR_ZERO_OUT_OF_RANGE: &str = "year 0 is out of range";

fn year_out_of_range(year: u16) -> String {
    format!("year {year} is out of range")
}

/// A `speedate` time as a `datetime.time`, with a fixed-offset zone when it has one.
pub(crate) fn time_value(time: &SpeedTime, vm: &mut VM<'_>) -> Value {
    time_type::allocate_parsed(
        i32::from(time.hour),
        i32::from(time.minute),
        i32::from(time.second),
        i32::try_from(time.microsecond).expect("microseconds are below a million"),
        time.tz_offset,
        vm,
    )
}

/// A `speedate` datetime as a `datetime.datetime`, aware when it carries an offset.
pub(crate) fn datetime_value(dt: &SpeedDateTime, vm: &mut VM<'_>) -> Result<Value, ErrorType> {
    datetime_type::allocate_parsed(
        i32::from(dt.date.year),
        i32::from(dt.date.month),
        i32::from(dt.date.day),
        i32::from(dt.time.hour),
        i32::from(dt.time.minute),
        i32::from(dt.time.second),
        i32::try_from(dt.time.microsecond).expect("microseconds are below a million"),
        dt.time.tz_offset,
        vm.heap,
    )
    .ok_or_else(|| ErrorType::DatetimeParsing {
        error: year_out_of_range(dt.date.year),
    })
}

/// A `speedate` duration as a `datetime.timedelta`. `speedate` bounds the
/// magnitude's days, but a negative one can still normalise past
/// `timedelta.min` (`-P999999999DT1S`), which raises `OverflowError` as in pydantic.
fn duration_value(duration: &Duration, heap: &Heap) -> RunResult<Value> {
    let micros = i128::from(duration.day) * 86_400_000_000
        + i128::from(duration.second) * 1_000_000
        + i128::from(duration.microsecond);
    let delta = timedelta_type::from_total_microseconds(if duration.positive { micros } else { -micros })?;
    Ok(Value::Ref(heap.allocate(HeapData::TimeDelta(delta))))
}

/// A `date` value as the naive `datetime` at its midnight, as a lax `datetime`
/// reads a date; `None` for any other value.
pub(crate) fn date_at_midnight(value: &Value, vm: &mut VM<'_>) -> Option<Value> {
    let Value::Ref(id) = value else { return None };
    let HeapData::Date(date) = vm.heap.get(*id) else {
        return None;
    };
    let (year, month, day) = date_type::to_ymd(*date);
    let (month, day) = (i32::try_from(month), i32::try_from(day));
    let (month, day) = (month.expect("month is 1..=12"), day.expect("day is 1..=31"));
    let midnight = datetime_type::allocate_parsed(year, month, day, 0, 0, 0, 0, None, vm.heap);
    Some(midnight.expect("a date's components are in range"))
}

/// Whether a `datetime` value is at midnight with no sub-second part, for
/// `date` validation of a datetime input.
pub(crate) fn datetime_is_midnight(value: &Value, vm: &VM<'_>) -> bool {
    let Value::Ref(id) = value else { return false };
    let HeapData::DateTime(dt) = vm.heap.get(*id) else {
        return false;
    };
    datetime_type::to_components(dt)
        .is_some_and(|(_, _, _, hour, minute, second, micro)| hour == 0 && minute == 0 && second == 0 && micro == 0)
}
