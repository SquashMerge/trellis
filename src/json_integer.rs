//! Exact JSON integers: a number is admitted only when its decimal or exponent spelling
//! is integral and inside the JSON safe-integer range, never through floating point. The MCP
//! wire admits RPC IDs and integer arguments with these, and the Architecture reads parse their
//! integer arguments the same way; `mcp::wire` re-exports them at their old paths.
use serde_json::Value;

pub const SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// Decode a JSON number without ever converting through floating point.
/// Accept exact integral decimal/exponent spellings in the JSON safe-integer range.
pub fn exact_safe_integer(raw: &str) -> Option<i64> {
    let (negative, text) = if let Some(s) = raw.strip_prefix('-') {
        (true, s)
    } else {
        (false, raw)
    };
    let (mantissa, exponent) = text
        .split_once(['e', 'E'])
        .map_or((text, "0"), |(a, b)| (a, b));
    let (integer, fraction) = mantissa
        .split_once('.')
        .map_or((mantissa, ""), |(a, b)| (a, b));
    if integer.is_empty()
        || !integer.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{integer}{fraction}");
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return Some(0);
    }
    let scale = (exponent.parse::<i64>().ok()? as i128) - (fraction.len() as i128);
    let (significant, zeros) = if scale < 0 {
        let remove = usize::try_from(-scale).ok()?;
        if remove > significant.len() - significant.trim_end_matches('0').len() {
            return None;
        }
        (&significant[..significant.len() - remove], 0usize)
    } else {
        (significant, usize::try_from(scale).ok()?)
    };
    if significant.len().checked_add(zeros)? > 16 {
        return None;
    }
    let mut value: i64 = 0;
    for b in significant.bytes() {
        value = value.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
    }
    for _ in 0..zeros {
        value = value.checked_mul(10)?;
    }
    (value <= SAFE_INTEGER).then_some(if negative { -value } else { value })
}
/// A JSON value that is an exact non-negative safe integer, by [`exact_safe_integer`].
pub fn uint(value: &Value) -> Option<u64> {
    let number = value.as_number()?;
    exact_safe_integer(&number.to_string()).and_then(|n| u64::try_from(n).ok())
}
