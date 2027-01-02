//! Types of the standard library and of common crates as scalars, those of each crate behind a
//! feature.
//!
//! How a scalar is written is said here, and not by the crate. Three of the crates have times: each
//! writes them in its own way, and reads more than it writes. A client is not to see which of them is
//! behind a field. So the texts are read and written in `moment` and `length`, and what there is for a
//! crate takes a value apart and puts one together.

use std::time::Duration;

/// What a schema says of a scalar, whichever Rust types have its values.
struct Said {
    name: &'static str,
    specified_by: Option<&'static str>,
    description: &'static str,
}

/// Makes `$ty` a value of the scalar `$said`, with what reads one and what writes one. It is what an
/// application writes for a type of its own, with what `derive(Scalar)` writes for it.
macro_rules! scalar {
    ($ty:ty, $said:expr, $read:expr, $write:expr) => {
        impl crate::ScalarType for $ty {
            const NAME: &'static str = $said.name;
            const SPECIFIED_BY: Option<&'static str> = $said.specified_by;
            const DESCRIPTION: Option<&'static str> = Some($said.description);

            fn read(value: &crate::Value) -> Result<Self, String> {
                $read(value)
            }

            #[inline]
            fn write(&self, sink: &mut crate::Sink) -> crate::Flow {
                $write(self, sink)
            }
        }

        impl crate::OutputType for $ty {
            type Kind = crate::Leaf;

            fn ty(schema: &mut crate::SchemaBuilder) -> crate::Type<crate::Leaf> {
                crate::scalar_type::<$ty>(schema)
            }
        }

        impl crate::InputType for $ty {
            type Kind = crate::Leaf;

            fn ty(schema: &mut crate::SchemaBuilder) -> crate::Type<crate::Leaf> {
                crate::scalar_type::<$ty>(schema)
            }

            fn read(value: Option<&crate::Value>) -> Result<Self, String> {
                crate::read_scalar::<$ty>(value)
            }
        }

        impl crate::Output for $ty {
            #[inline]
            fn emit(self, sink: &mut crate::Sink) -> crate::Flow {
                crate::ScalarType::write(&self, sink)
            }
        }

        impl crate::OutputRef for $ty {
            #[inline]
            fn emit_ref(&self, sink: &mut crate::Sink) -> crate::Flow {
                crate::ScalarType::write(self, sink)
            }
        }
    };
}

// They come after the macro, which they see only so.
#[cfg(feature = "chrono")]
mod chrono;
#[cfg(feature = "jiff")]
mod jiff;
mod length;
#[cfg(any(feature = "chrono", feature = "jiff", feature = "time"))]
mod moment;
#[cfg(feature = "rust_decimal")]
mod rust_decimal;
#[cfg(feature = "time")]
mod time;
#[cfg(feature = "url")]
mod url;
#[cfg(feature = "uuid")]
mod uuid;

const NANOS: u128 = 1_000_000_000;

scalar!(
    Duration,
    length::DURATION,
    |value| length::read(value, |nanos| {
        let nanos = u128::try_from(nanos).ok()?;
        Some(Duration::new(u64::try_from(nanos / NANOS).ok()?, (nanos % NANOS) as u32))
    }),
    // The longest is of 2^64 seconds, which is far from the bound of an `i128`.
    |duration: &Duration, sink| length::write(duration.as_nanos() as i128, sink)
);

/// A short text that is put together without an allocation: none of the scalars is longer.
struct Text {
    bytes: [u8; Text::LONGEST],
    length: usize,
}

impl Text {
    const LONGEST: usize = 64;

    fn new() -> Self {
        Text { bytes: [0; Text::LONGEST], length: 0 }
    }

    fn push(&mut self, text: &str) {
        self.bytes[self.length..self.length + text.len()].copy_from_slice(text.as_bytes());
        self.length += text.len();
    }

    /// Adds `number` with as many digits as it has, and zeros before it if those are fewer than
    /// `digits`.
    fn number(&mut self, mut number: u64, digits: usize) {
        let length = number.checked_ilog10().map_or(1, |last| last as usize + 1).max(digits);
        for place in self.bytes[self.length..self.length + length].iter_mut().rev() {
            *place = b'0' + (number % 10) as u8;
            number /= 10;
        }
        self.length += length;
    }

    /// Adds what is beyond a whole second, with its point, in as many digits as it takes: nothing for
    /// nothing.
    fn fraction(&mut self, nanos: u32) {
        if nanos == 0 {
            return;
        }
        self.push(".");
        self.number(nanos.into(), 9);
        while self.bytes[self.length - 1] == b'0' {
            self.length -= 1;
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.length]).expect("it was put together of texts")
    }
}
