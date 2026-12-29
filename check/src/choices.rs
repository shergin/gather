//! The bytes of a case, read as decisions.

/// A small generator of pseudo-random numbers (splitmix64).
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    pub fn word(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `n`, which is not 0.
    pub fn below(&mut self, n: usize) -> usize {
        (self.word() % n as u64) as usize
    }
}

/// The bytes of case number `index` of the campaign `seed`. Sizes vary, and in some cases most
/// bytes are zero, which leaves a few decisions that stand out among simple ones.
pub fn bytes_for(seed: u64, index: u64) -> Vec<u8> {
    let mut rng = Rng::new(Rng::new(seed).word() ^ index.wrapping_mul(0xd134_2543_de82_ef95));
    let len = if cfg!(miri) { [24, 48, 96][rng.below(3)] } else { [24, 48, 96, 192, 192, 384, 768, 2048][rng.below(8)] };
    let zeros = [0, 0, 0, 0, 0, 1, 1, 2][rng.below(8)];
    let mut fill = |len: usize| -> Vec<u8> {
        let mut byte = || {
            let word = rng.word();
            if (word >> 32) % 4 < zeros { 0 } else { word as u8 }
        };
        (0..len).map(|_| byte()).collect()
    };
    join(&fill(len), &fill(if cfg!(miri) { len } else { len / 2 + 32 }))
}

/// Two strings of bytes as one: the length of the first in two bytes, and then both.
pub fn join(first: &[u8], second: &[u8]) -> Vec<u8> {
    let len = u16::try_from(first.len()).expect("the bytes of a case are few");
    [&len.to_le_bytes(), first, second].concat()
}

/// What [`join`] joined. Any string of bytes can be split.
pub fn split(bytes: &[u8]) -> (&[u8], &[u8]) {
    let (len, rest) = match bytes {
        [low, high, rest @ ..] => (usize::from(u16::from_le_bytes([*low, *high])), rest),
        _ => (0, &[][..]),
    };
    rest.split_at(len.min(rest.len()))
}

/// A cursor over the bytes of a case. It yields zeros when it runs out, and a zero is always
/// the simplest decision.
pub struct Choices<'b> {
    bytes: &'b [u8],
    taken: usize,
}

impl<'b> Choices<'b> {
    pub fn new(bytes: &'b [u8]) -> Self {
        Choices { bytes, taken: 0 }
    }

    pub fn byte(&mut self) -> u8 {
        self.taken += 1;
        self.bytes.get(self.taken - 1).copied().unwrap_or(0)
    }

    /// A number below `n`, which is at most 256.
    pub fn below(&mut self, n: usize) -> usize {
        usize::from(self.byte()) % n
    }

    pub fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }

    /// True for `rate` of the 256 bytes, the highest ones.
    pub fn odds(&mut self, rate: u8) -> bool {
        self.byte() > 255 - rate
    }

    pub fn word(&mut self) -> u64 {
        (0..8).fold(0, |word, _| word << 8 | u64::from(self.byte()))
    }

    /// 32 decisions, or 16 of two bits.
    pub fn bits(&mut self) -> u32 {
        (0..4).fold(0, |bits, _| bits << 8 | u32::from(self.byte()))
    }

    /// How many bytes were asked for.
    pub fn taken(&self) -> usize {
        self.taken
    }

    /// Goes to where [`taken`](Self::taken) was `taken`: what is read there is read again.
    pub fn go_to(&mut self, taken: usize) {
        self.taken = taken;
    }
}

/// `bytes` as hexadecimal digits.
pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The bytes that `text` names, or `None` if it is not pairs of hexadecimal digits.
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.chars().map(|digit| digit.to_digit(16).map(|digit| digit as u8)).collect::<Option<_>>()?;
    digits.len().is_multiple_of(2).then(|| digits.chunks(2).map(|pair| pair[0] << 4 | pair[1]).collect())
}
