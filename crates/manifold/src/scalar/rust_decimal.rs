//! The type of `rust_decimal`.

use ::rust_decimal::Decimal;

use crate::{Flow, Sink, Value};

use super::Said;

/// A string, since a client that reads a number of JSON as a float of 64 bits loses the digits that a
/// decimal is there for. The text that is published for this name has a number.
const DECIMAL: Said =
    Said { name: "Decimal", specified_by: None, description: "A decimal number with all its digits, in a string: `\"12.50\"`. A number is taken for one, as it is written." };

scalar!(Decimal, DECIMAL, read, write);

fn read(value: &Value) -> Result<Decimal, String> {
    let (Value::String(text) | Value::Int(text) | Value::Float(text)) = value else { return Err(wrong()) };
    let (number, exponent) = match text.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, exponent.parse::<i32>().map_err(|_| wrong())?),
        None => (&**text, 0),
    };
    let (sign, digits) = number.strip_prefix('-').map_or(("", number), |digits| ("-", digits));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty() || digits.ends_with('.') || !whole.bytes().chain(fraction.bytes()).all(|byte| byte.is_ascii_digit()) {
        return Err(wrong());
    }
    let plain = match exponent {
        0 => Some(number.to_owned()),
        _ => written_out(whole, fraction, exponent).map(|digits| format!("{sign}{digits}")),
    };
    // The usual reader of the crate, and the one that it has for exponents, round what does not fit.
    plain.and_then(|plain| Decimal::from_str_exact(&plain).ok()).ok_or_else(|| "it is a number with more digits than a decimal keeps".to_owned())
}

/// A number with its point moved by `exponent`, if that is not further than it can be in one that fits.
fn written_out(whole: &str, fraction: &str, exponent: i32) -> Option<String> {
    // A decimal has 28 digits after its point at most, and one more before it.
    let most = 2 * 28;
    let zeros = "0".repeat(Some(exponent.unsigned_abs()).filter(|moved| *moved <= most)? as usize);
    let (before, after) = if exponent < 0 { (format!("{zeros}{whole}"), fraction.to_owned()) } else { (whole.to_owned(), format!("{fraction}{zeros}")) };
    let digits = format!("{before}{after}");
    // By as much as zeros were added on that side, so the point is in the digits or at their end.
    let (before, after) = digits.split_at(before.len().checked_add_signed(exponent as isize)?);
    // Zeros that were added and are not needed would count as digits.
    let after = if exponent > 0 { after.get(..fraction.len().saturating_sub(exponent as usize))? } else { after };
    let before = Some(before.trim_start_matches('0')).filter(|before| !before.is_empty()).unwrap_or("0");
    Some(if after.is_empty() { before.to_owned() } else { format!("{before}.{after}") })
}

fn wrong() -> String {
    "it is not a decimal number, such as `12.50`".to_owned()
}

fn write(number: &Decimal, sink: &mut Sink) -> Flow {
    sink.str(&number.to_string())
}
