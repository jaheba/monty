//! Numeric and boolean coercion shared by Python and JSON validators.
use num_bigint::BigInt;

use crate::catalogue::ErrorType;

/// `'true'`, `'1'`, `'yes'`, `'on'`, `'t'`, `'y'` and their negatives, case-insensitively.
pub fn str_as_bool(text: &str) -> Result<bool, ErrorType> {
    if text == "0"
        || text.eq_ignore_ascii_case("f")
        || text.eq_ignore_ascii_case("n")
        || text.eq_ignore_ascii_case("no")
        || text.eq_ignore_ascii_case("off")
        || text.eq_ignore_ascii_case("false")
    {
        Ok(false)
    } else if text == "1"
        || text.eq_ignore_ascii_case("t")
        || text.eq_ignore_ascii_case("y")
        || text.eq_ignore_ascii_case("on")
        || text.eq_ignore_ascii_case("yes")
        || text.eq_ignore_ascii_case("true")
    {
        Ok(true)
    } else {
        Err(ErrorType::BoolParsing {})
    }
}

/// Only `0` and `1` are booleans.
pub fn int_as_bool(int: i64) -> Result<bool, ErrorType> {
    match int {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(ErrorType::BoolParsing {}),
    }
}

/// An integral float as an `int`; a fraction, infinity or NaN is refused.
#[expect(clippy::cast_possible_truncation, reason = "the range check keeps the cast exact")]
pub fn float_as_int(float: f64) -> Result<i64, ErrorType> {
    if float.is_infinite() || float.is_nan() {
        Err(ErrorType::FiniteNumber {})
    } else if float % 1.0 != 0.0 {
        Err(ErrorType::IntFromFloat {})
    } else if (i64::MIN as f64) < float && float < (i64::MAX as f64) {
        Ok(float as i64)
    } else {
        Err(ErrorType::IntParsingSize {})
    }
}

/// Text as an `int`: plain digits, then pydantic's cleaned form (surrounding
/// whitespace, a sign, leading zeros, `1_000` separators, a `.0` fraction).
pub fn str_as_int(text: &str) -> Result<Digits, ErrorType> {
    match parse_digits(text) {
        Ok(value) => return Ok(value),
        Err(DigitsError::TooLong) => return Err(ErrorType::IntParsingSize {}),
        Err(DigitsError::NotDigits) => {}
    }
    match clean_int_str(text) {
        Some(cleaned) => match parse_digits(&cleaned) {
            Ok(value) => Ok(value),
            Err(_) => Err(ErrorType::IntParsing {}),
        },
        None => Err(ErrorType::IntParsing {}),
    }
}

/// Text as a `float`: Rust's parser after trimming, then with `_` separators removed.
pub fn str_as_float(text: &str) -> Result<f64, ErrorType> {
    match text.trim().parse::<f64>() {
        Ok(float) => Ok(float),
        Err(_) => match strip_underscores(text).and_then(|stripped| stripped.parse().ok()) {
            Some(float) => Ok(float),
            None => Err(ErrorType::FloatParsing {}),
        },
    }
}

/// A parsed integer, big when it overflows `i64`.
#[derive(Debug, PartialEq)]
pub enum Digits {
    Small(i64),
    Big(BigInt),
}

enum DigitsError {
    NotDigits,
    /// More than 4300 digits, excluding the optional sign.
    TooLong,
}

/// Parses an optionally negative run of ASCII digits, as `jiter`'s
/// `NumberInt::try_from` does: a leading zero is refused first, then a number
/// over 4300 digits, then anything after the digits.
fn parse_digits(text: &str) -> Result<Digits, DigitsError> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let run = digits.bytes().take_while(u8::is_ascii_digit).count();
    if run == 0 || (run > 1 && digits.starts_with('0')) {
        return Err(DigitsError::NotDigits);
    }
    if run > 4300 {
        return Err(DigitsError::TooLong);
    }
    if run != digits.len() {
        return Err(DigitsError::NotDigits);
    }
    match text.parse::<i64>() {
        Ok(value) => Ok(Digits::Small(value)),
        Err(_) => text
            .parse::<BigInt>()
            .map(Digits::Big)
            .map_err(|_| DigitsError::NotDigits),
    }
}

/// pydantic-core's `strip_underscores`: `1_000` becomes `1000`; a leading,
/// trailing or doubled underscore disqualifies the text.
fn strip_underscores(text: &str) -> Option<String> {
    if text.starts_with('_') || text.ends_with('_') || !text.contains('_') || text.contains("__") {
        None
    } else {
        Some(text.replace('_', ""))
    }
}

/// pydantic-core's `clean_int_str`: the digits of an integer written with
/// surrounding whitespace, a sign, leading zeros, underscores or a `.000`
/// fraction, or `None` when the text is not such an integer.
fn clean_int_str(text: &str) -> Option<String> {
    let len_before = text.len();
    let mut s = text.trim();
    if let Some(suffix) = s.strip_prefix('+') {
        if suffix.starts_with('-') {
            return None;
        }
        s = suffix;
    }
    let mut is_negative = false;
    if let Some(suffix) = s.strip_prefix('-') {
        if suffix.starts_with('-') || suffix.starts_with('+') {
            return None;
        }
        is_negative = true;
        s = suffix;
    }
    s = strip_leading_zeros(s)?;
    if let Some(i) = s.find('.') {
        let decimal_part = &s[i + 1..];
        if !decimal_part.is_empty() && decimal_part.chars().all(|c| c == '0') {
            s = &s[..i];
        }
    }
    let sign = if is_negative { "-" } else { "" };
    if let Some(stripped) = strip_underscores(s) {
        return Some(format!("{sign}{stripped}"));
    }
    if len_before == s.len() {
        return None;
    }
    Some(format!("{sign}{s}"))
}

/// Drops leading zeros (and the underscores among them), keeping one zero for `0`.
fn strip_leading_zeros(s: &str) -> Option<&str> {
    let mut chars = s.char_indices();
    match chars.next() {
        Some((_, '0')) => (),
        Some((_, c)) if ('1'..='9').contains(&c) || c == '-' => return Some(s),
        _ => return None,
    }
    for (i, c) in chars {
        match c {
            '0' | '_' => (),
            '1'..='9' | '-' => return Some(&s[i..]),
            '.' => return Some(&s[(i - 1)..]),
            _ => return None,
        }
    }
    Some(&s[s.len() - 1..])
}
