//! The scalars `UUID`, `URL` and `Decimal`: what is written for a value, and what is read and refused.

mod scalar_kit;

use manifold::{InputType, Request, Value};
use rust_decimal::Decimal;
use scalar_kit::*;
use url::Url;
use uuid::Uuid;

// ---- UUIDs --------------------------------------------------------------------------------

const NO_UUID: &str = "it is not a UUID, such as `550e8400-e29b-41d4-a716-446655440000`";

/// It is read in either case and written in the lower one, whichever version it says it is of.
#[test]
fn uuids() {
    let id = Uuid::from_u128(0x550e8400_e29b_41d4_a716_446655440000);
    reads::<Uuid>(&[
        ("550e8400-e29b-41d4-a716-446655440000", id, "550e8400-e29b-41d4-a716-446655440000"),
        ("550E8400-E29B-41D4-A716-446655440000", id, "550e8400-e29b-41d4-a716-446655440000"),
        ("550e8400-E29b-41D4-a716-446655440000", id, "550e8400-e29b-41d4-a716-446655440000"),
        ("00000000-0000-0000-0000-000000000000", Uuid::nil(), "00000000-0000-0000-0000-000000000000"),
        ("FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF", Uuid::max(), "ffffffff-ffff-ffff-ffff-ffffffffffff"),
        ("01234567-89ab-cdef-0123-456789abcdef", Uuid::from_u128(0x0123456789abcdef0123456789abcdef), "01234567-89ab-cdef-0123-456789abcdef"),
    ]);
}

#[test]
fn texts_that_are_no_uuid() {
    let long = "5".repeat(100_000);
    let texts = [
        "",
        " ",
        "1",
        "nil",
        // The other forms that the crate reads, and some of them as long as the right one.
        "550e8400e29b41d4a716446655440000",
        "{550e8400-e29b-41d4-a716-446655440000}",
        "urn:uuid:550e8400-e29b-41d4-a716-446655440000",
        "{550e8400e29b41d4a7164466554400000}",
        "{550e8400e29b41d4a71644665544000000}",
        "urn:uuid:550e8400e29b41d4a71644665544",
        // Hyphens that are not there, or are elsewhere.
        "550e8400-e29b-41d4-a7164466554400000",
        "550e840-0e29b-41d4-a716-446655440000",
        "550e8400e-29b-41d4-a716-446655440000",
        "550e8400-e29b-41d4-a716-44665544000-",
        "-50e8400-e29b-41d4-a716-446655440000",
        "550e8400_e29b_41d4_a716_446655440000",
        "------------------------------------",
        "550e8400\u{2010}e29b-41d4-a716-4466554400",
        // One digit less and one more.
        "550e8400-e29b-41d4-a716-44665544000",
        "550e8400-e29b-41d4-a716-4466554400000",
        "550e8400-e29b-41d4-a716",
        "g50e8400-e29b-41d4-a716-446655440000",
        "550e8400-e29b-41d4-a716-44665544000g",
        "+50e8400-e29b-41d4-a716-446655440000",
        // 36 bytes, with one of two in it, and 36 characters.
        "550e8400-e29b-41d4-a716-4466554400é",
        "é50e8400-e29b-41d4-a716-44665544000",
        "é50e8400-e29b-41d4-a716-446655440000",
        " 550e8400-e29b-41d4-a716-44665544000",
        "550e8400-e29b-41d4-a716-446655440000 ",
        "550e8400-e29b-41d4-a716-446655440000\n",
        &long,
    ];
    refuses::<Uuid>(NO_UUID, &texts);
    for value in no_strings() {
        assert_eq!(<Uuid as InputType>::read(Some(&value)), Err(NO_UUID.to_owned()), "{value}");
    }
    let good = "550e8400-e29b-41d4-a716-446655440000";
    // One digit in the place of another one is the only thing that makes another UUID.
    spoiled(good, |text| match read::<Uuid>(text) {
        Ok(id) => assert!(text.len() == 36 && scalar_kit::text(id) == text, "{text:?}"),
        Err(wrong) => assert_eq!(wrong, NO_UUID),
    });
}

// ---- URLs ---------------------------------------------------------------------------------

const NO_URL: &str = "it is not a URL with its scheme, such as `https://example.com/`";

/// What the crate makes of a text is the value, and is what is written: a URL has one form of each kind.
#[test]
fn urls() {
    let url = |text: &str| Url::parse(text).unwrap();
    let long = format!("https://example.com/{}", "a".repeat(100_000));
    reads::<Url>(&[
        ("https://example.com/", url("https://example.com/"), "https://example.com/"),
        ("https://example.com", url("https://example.com/"), "https://example.com/"),
        ("HTTPS://EXAMPLE.com:443/A/../B?q=a b#c d", url("https://example.com/B?q=a%20b#c%20d"), "https://example.com/B?q=a%20b#c%20d"),
        ("http://user:pass@example.com:8080/a?b=c&d=%20#e", url("http://user:pass@example.com:8080/a?b=c&d=%20#e"), "http://user:pass@example.com:8080/a?b=c&d=%20#e"),
        ("https://example.com/é?é", url("https://example.com/%C3%A9?%C3%A9"), "https://example.com/%C3%A9?%C3%A9"),
        ("https://[::1]:80/", url("https://[::1]:80/"), "https://[::1]:80/"),
        ("http://127.1/", url("http://127.0.0.1/"), "http://127.0.0.1/"),
        ("mailto:ada@example.com", url("mailto:ada@example.com"), "mailto:ada@example.com"),
        ("file:///etc/hosts", url("file:///etc/hosts"), "file:///etc/hosts"),
        // Quotes and a backslash, which are written as JSON writes them.
        ("data:text/plain,\"a\\b\"", url("data:text/plain,\"a\\b\""), "data:text/plain,\"a\\b\""),
        // What browsers pass over.
        (" https://example.com/a\n", url("https://example.com/a"), "https://example.com/a"),
        ("https://exam\tple.com/", url("https://example.com/"), "https://example.com/"),
        (&long, url(&long), &long),
    ]);
}

#[test]
fn texts_that_are_no_url() {
    let texts = [
        "",
        " ",
        "example.com",
        "www.example.com/a",
        "/a/b",
        "a/b",
        "../a",
        "?q=1",
        "#a",
        "//example.com/",
        "https://",
        "https://exa mple.com/",
        "http://[::1",
        "http://a:99999/",
        "1http://a/",
        "é://a/",
        ":",
        "://a",
    ];
    refuses::<Url>(NO_URL, &texts);
    for value in no_strings() {
        assert_eq!(<Url as InputType>::read(Some(&value)), Err(NO_URL.to_owned()), "{value}");
    }
    spoiled("https://user:pass@é.example.com:8080/a?b=c#d", |text| _ = read::<Url>(text));
}

// ---- Decimals -----------------------------------------------------------------------------

const NO_DECIMAL: &str = "it is not a decimal number, such as `12.50`";
const TOO_LONG: &str = "it is a number with more digits than a decimal keeps";

/// A decimal with its digits and its scale: two with the same number are equal for the crate.
#[track_caller]
fn decimal(text: &str) -> Result<(i128, u32), String> {
    read::<Decimal>(text).map(|decimal| (decimal.mantissa(), decimal.scale()))
}

const DECIMALS: [(&str, i128, u32, &str); 47] = [
    ("0", 0, 0, "0"),
    ("1", 1, 0, "1"),
    ("-1", -1, 0, "-1"),
    ("12.50", 1_250, 2, "12.50"),
    ("-12.50", -1_250, 2, "-12.50"),
    ("12", 12, 0, "12"),
    ("12.00", 1_200, 2, "12.00"),
    ("0.1", 1, 1, "0.1"),
    ("-0.001", -1, 3, "-0.001"),
    ("0.00", 0, 2, "0.00"),
    // Nothing has no sign, and zeros before a number are not of it.
    ("-0", 0, 0, "0"),
    ("-0.0", 0, 1, "0.0"),
    ("007", 7, 0, "7"),
    ("00.50", 50, 2, "0.50"),
    ("0000000000000000000000000000000000000001", 1, 0, "1"),
    // The digits of a float end before these do.
    ("0.1000000000000000055511151231", 1_000_000_000_000_000_055_511_151_231, 28, "0.1000000000000000055511151231"),
    ("12345678901234567890.12", 1_234_567_890_123_456_789_012, 2, "12345678901234567890.12"),
    ("9007199254740993", 9_007_199_254_740_993, 0, "9007199254740993"),
    // The most of them.
    ("1234567890123456789012345678", 1_234_567_890_123_456_789_012_345_678, 0, "1234567890123456789012345678"),
    ("0.1234567890123456789012345678", 1_234_567_890_123_456_789_012_345_678, 28, "0.1234567890123456789012345678"),
    ("1.2345678901234567890123456789", 12_345_678_901_234_567_890_123_456_789, 28, "1.2345678901234567890123456789"),
    ("79228162514264337593543950335", 79_228_162_514_264_337_593_543_950_335, 0, "79228162514264337593543950335"),
    ("-79228162514264337593543950335", -79_228_162_514_264_337_593_543_950_335, 0, "-79228162514264337593543950335"),
    ("7.9228162514264337593543950335", 79_228_162_514_264_337_593_543_950_335, 28, "7.9228162514264337593543950335"),
    ("0.0000000000000000000000000001", 1, 28, "0.0000000000000000000000000001"),
    ("0.0000000000000000000000000000", 0, 28, "0.0000000000000000000000000000"),
    // With an exponent, which moves the point and adds no digits after it.
    ("1e0", 1, 0, "1"),
    ("1.50e0", 150, 2, "1.50"),
    ("1.50e-0", 150, 2, "1.50"),
    ("1e3", 1_000, 0, "1000"),
    ("1E3", 1_000, 0, "1000"),
    ("1e+3", 1_000, 0, "1000"),
    ("1e03", 1_000, 0, "1000"),
    ("-1.5e3", -1_500, 0, "-1500"),
    ("1.50e1", 150, 1, "15.0"),
    ("1.50e2", 150, 0, "150"),
    ("1.50e3", 1_500, 0, "1500"),
    ("0.05e1", 5, 1, "0.5"),
    ("0.05e2", 5, 0, "5"),
    ("0e5", 0, 0, "0"),
    ("1e-3", 1, 3, "0.001"),
    ("15e-1", 15, 1, "1.5"),
    ("100e-2", 100, 2, "1.00"),
    ("-12.5e-3", -125, 4, "-0.0125"),
    ("1e28", 10_000_000_000_000_000_000_000_000_000, 0, "10000000000000000000000000000"),
    ("1e-28", 1, 28, "0.0000000000000000000000000001"),
    ("79228162514264337593543950335e-28", 79_228_162_514_264_337_593_543_950_335, 28, "7.9228162514264337593543950335"),
];

#[test]
fn decimals() {
    for (given, mantissa, scale, expected) in DECIMALS {
        let value = Decimal::try_from_i128_with_scale(mantissa, scale).unwrap();
        assert_eq!(decimal(given), Ok((mantissa, scale)), "{given}");
        assert_eq!(text(value), expected, "{given}");
        assert_eq!(decimal(expected), Ok((mantissa, scale)), "{expected}");
    }
    assert_eq!(text(Decimal::MIN), "-79228162514264337593543950335");
    // The crate has a zero with a sign too, which is equal to the other one.
    assert_eq!(text(-Decimal::ZERO), "-0");
}

/// A number is read as it is written in a document. In JSON one without a fraction is an integer,
/// however it is written, and has no zeros after its point.
#[test]
fn decimals_as_numbers() {
    for (given, mantissa, scale, _) in DECIMALS {
        // Neither language has zeros before a number.
        if given.trim_start_matches('-').starts_with("00") || given.starts_with("007") {
            continue;
        }
        let number = if given.contains(['.', 'e', 'E']) { Value::Float(given.into()) } else { Value::Int(given.into()) };
        let read = <Decimal as InputType>::read(Some(&number)).map(|decimal| (decimal.mantissa(), decimal.scale()));
        assert_eq!(read, Ok((mantissa, scale)), "{given}");
    }
    let service = same::<Decimal>();
    for (number, in_a_document, in_json) in [
        ("12", "12", "12"),
        ("12.50", "12.50", "12.50"),
        ("-0.1", "-0.1", "-0.1"),
        ("15e-1", "1.5", "1.5"),
        ("1.5e3", "1500", "1500"),
        ("12345678901234567890.12", "12345678901234567890.12", "12345678901234567890.12"),
        ("79228162514264337593543950335", "79228162514264337593543950335", "79228162514264337593543950335"),
        ("0.1000000000000000055511151231", "0.1000000000000000055511151231", "0.1000000000000000055511151231"),
        ("12.00", "12.00", "12"),
    ] {
        data(&service, &format!("{{ same(value: {number}) }}"), &format!(r#"{{"same":"{in_a_document}"}}"#));
        let reply = ask_with(&service, "query($v: Decimal!) { same(value: $v) }", Some(&format!(r#"{{"v":{number}}}"#)), Request::default());
        assert_eq!(reply, format!(r#"{{"data":{{"same":"{in_json}"}}}}"#), "{number}");
    }
}

/// One more digit than there is room for is not rounded away, zero or not.
#[test]
fn decimals_that_do_not_fit() {
    let (nines, zeros) = ("9".repeat(100_000), "0".repeat(100_000));
    let texts = [
        "79228162514264337593543950336",
        "-79228162514264337593543950336",
        "99999999999999999999999999999",
        "100000000000000000000000000000",
        "7.9228162514264337593543950336",
        "0.12345678901234567890123456789",
        "0.00000000000000000000000000001",
        "0.00000000000000000000000000000",
        "12345678901234567890.123456789012",
        "1e29",
        "8e28",
        "1.0e-28",
        "1e-29",
        "1e56",
        "1e57",
        "1e-56",
        "1e-57",
        "1e2147483647",
        "1e-2147483647",
        "1e-2147483648",
        &nines,
        &format!("0.{nines}"),
        &format!("0.{zeros}"),
        &format!("{nines}e-28"),
        &format!("{nines}.{nines}e28"),
    ];
    refuses::<Decimal>(TOO_LONG, &texts);
    for text in &texts[..20] {
        let number = Value::Float((*text).into());
        assert_eq!(<Decimal as InputType>::read(Some(&number)), Err(TOO_LONG.to_owned()), "{text}");
    }
}

#[test]
fn texts_that_are_no_decimal() {
    let long = ["-", "e", ".", "1.", "1e"].map(|part| part.repeat(50_000));
    let texts = [
        "",
        " ",
        "-",
        "+",
        ".",
        "-.",
        "+1",
        "--1",
        "-+1",
        "1-",
        ".5",
        "-.5",
        "5.",
        "5.e1",
        ".5e1",
        "1.2.3",
        "1..2",
        "1,5",
        "1_000",
        "1 000",
        "1'000",
        "0x1F",
        "1f",
        "ten",
        "NaN",
        "Infinity",
        "-inf",
        "e",
        "e5",
        "-e5",
        "1e",
        "1e+",
        "1e-",
        "1e+-5",
        "1e 5",
        "1e5e5",
        "1e5.0",
        "1e5E5",
        "1e0x1",
        " 1",
        "1 ",
        "1\n",
        "1\0",
        "1é",
        "é1",
        "1.é",
        "1eé",
        "१२",
        "1e५",
        "\u{2212}1",
        "$1",
        "1%",
        &long[0],
        &long[1],
        &long[2],
        &long[3],
        &long[4],
    ];
    refuses::<Decimal>(NO_DECIMAL, &texts);
    let others = [Value::Null, Value::from(true), Value::enumeration("E1"), Value::List(vec![Value::from(1)]), Value::from([("value", 1)])];
    for value in others {
        assert_eq!(<Decimal as InputType>::read(Some(&value)), Err(NO_DECIMAL.to_owned()), "{value}");
    }
    for good in ["-12.50", "1.5e-3", "79228162514264337593543950335", "0.0000000000000000000000000001"] {
        spoiled(good, |text| assert!(text.is_ascii() || read::<Decimal>(text) == Err(NO_DECIMAL.to_owned()), "{text:?}"));
        spoiled(good, |text| _ = read::<Decimal>(text));
    }
}
