//! What an encrypted PDF that opens without a password is enciphered with (ISO 32000-2, 7.6): RC4 and AES, and the
//! digests its keys are made with. Only for reading. Nothing here is secret, so nothing guards against being timed.

use std::sync::LazyLock;

pub(super) fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut state: Vec<u8> = (0..=255).collect();
    let at = |state: &[u8], i: u8| state.get(usize::from(i)).copied().unwrap_or(0);
    let mut j = 0_u8;
    for (i, k) in (0..=255).zip(key.iter().cycle()) {
        j = j.wrapping_add(at(&state, i)).wrapping_add(*k);
        state.swap(i.into(), j.into());
    }
    let (mut i, mut j) = (0_u8, 0_u8);
    let step = |byte: &u8| {
        i = i.wrapping_add(1);
        j = j.wrapping_add(at(&state, i));
        state.swap(i.into(), j.into());
        byte ^ at(&state, at(&state, i).wrapping_add(at(&state, j)))
    };
    data.iter().map(step).collect()
}

/// Twice `a`, in the field AES counts in.
const fn twice(a: u8) -> u8 {
    (a << 1) ^ (if a & 0x80 == 0 { 0 } else { 0x1B })
}

fn times(mut a: u8, mut b: u8) -> u8 {
    let mut out = 0;
    while b > 0 {
        out ^= if b & 1 == 1 { a } else { 0 };
        a = twice(a);
        b >>= 1;
    }
    out
}

/// AES's substitution (FIPS 197, 5.1.1), and its inverse.
static BOXES: LazyLock<([u8; 256], [u8; 256])> = LazyLock::new(|| {
    let (mut there, mut back) = ([0x63; 256], [0; 256]);
    // 3 generates the field, and its inverse F6 goes through the inverses.
    let (mut p, mut q) = (1_u8, 1_u8);
    for _ in 0..255 {
        let mixed = [0, 1, 2, 3, 4].iter().fold(0x63, |out, by| out ^ q.rotate_left(*by));
        put(&mut there, p, mixed);
        p = times(p, 3);
        q = times(q, 0xF6);
    }
    for (from, to) in (0..=255).zip(there) {
        put(&mut back, to, from);
    }
    (there, back)
});

fn put(table: &mut [u8; 256], at: u8, value: u8) {
    let place = table.iter_mut().skip(usize::from(at)).take(1);
    place.for_each(|place| *place = value);
}

fn substitute(table: &[u8; 256], byte: u8) -> u8 {
    table.get(usize::from(byte)).copied().unwrap_or(0)
}

type Block = [u8; 16];

/// AES with a key of 16 or 32 bytes, its rounds' keys made.
pub(super) struct Aes(Vec<Block>);

impl Aes {
    pub(super) fn new(key: &[u8]) -> Self {
        let words = key.len() / 4;
        let mut bytes = key.to_vec();
        let mut constant = 1;
        for i in words..4 * (words + 7) {
            let mut word: [u8; 4] = bytes.last_chunk().copied().unwrap_or_default();
            if i.is_multiple_of(words) {
                word.rotate_left(1);
            }
            if i.is_multiple_of(words) || (words > 6 && i % words == 4) {
                word = word.map(|b| substitute(&BOXES.0, b));
            }
            if i.is_multiple_of(words) {
                let [first, ..] = &mut word;
                *first ^= constant;
                constant = twice(constant);
            }
            let before = bytes.len() - key.len();
            let old: Vec<u8> = bytes.get(before..before + 4).unwrap_or_default().to_vec();
            bytes.extend(old.iter().zip(word).map(|(a, b)| a ^ b));
        }
        Self(bytes.as_chunks().0.to_vec())
    }

    fn encrypt(&self, mut block: Block) -> Block {
        let last = self.0.len() - 1;
        for (round, key) in self.0.iter().enumerate() {
            if round > 0 {
                block = shifted(block.map(|b| substitute(&BOXES.0, b)), 5);
            }
            if round > 0 && round < last {
                block = mixed(block, [2, 3, 1, 1]);
            }
            block = xor(block, key);
        }
        block
    }

    fn decrypt(&self, mut block: Block) -> Block {
        let last = self.0.len() - 1;
        for (round, key) in self.0.iter().enumerate().rev() {
            block = xor(block, key);
            if round > 0 && round < last {
                block = mixed(block, [14, 11, 13, 9]);
            }
            if round > 0 {
                block = shifted(block, 13).map(|b| substitute(&BOXES.1, b));
            }
        }
        block
    }

    /// Decipher whole blocks, each mixed with the one before it, the first with `start`.
    pub(super) fn decrypt_chain(&self, mut start: Block, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for block in data.as_chunks().0 {
            out.extend(xor(self.decrypt(*block), &start));
            start = *block;
        }
        out
    }

    pub(super) fn encrypt_chain(&self, mut start: Block, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for block in data.as_chunks().0 {
            start = self.encrypt(xor(*block, &start));
            out.extend(start);
        }
        out
    }

    /// Decipher a string or stream: the first block is the one to start with, and the last says how much of it is padding.
    pub(super) fn open(&self, data: &[u8]) -> Vec<u8> {
        let Some((start, data)) = data.split_first_chunk() else {
            return Vec::new();
        };
        let mut out = self.decrypt_chain(*start, data);
        let padding = out.last().map_or(0, |n| usize::from(*n));
        if (1..=16).contains(&padding) {
            out.truncate(out.len().saturating_sub(padding));
        }
        out
    }
}

fn xor(block: Block, with: &Block) -> Block {
    let mut out = block;
    for (byte, with) in out.iter_mut().zip(with) {
        *byte ^= with;
    }
    out
}

/// The bytes of `block`, each from `step` times its place further on.
fn shifted(block: Block, step: usize) -> Block {
    std::array::from_fn(|i| block.get(i * step % 16).copied().unwrap_or(0))
}

/// Each column multiplied by the matrix whose first row is `row`.
fn mixed(block: Block, row: [u8; 4]) -> Block {
    std::array::from_fn(|i| {
        let column = block.iter().skip(i / 4 * 4).take(4);
        let row = row.iter().cycle().skip(4 - i % 4);
        column.zip(row).fold(0, |sum, (byte, by)| sum ^ times(*byte, *by))
    })
}

/// The first `count` prime numbers.
fn primes(count: usize) -> Vec<u128> {
    let is_prime = |n: &u128| (2..*n).take_while(|d| d * d <= *n).all(|d| !n.is_multiple_of(d));
    (2..).filter(is_prime).take(count).collect()
}

/// The first 64 bits after the point of the root of `n` whose power it is.
fn fraction(n: u128, power: usize) -> u64 {
    // The whole of what `root` / 2^64 comes to, raised to that power, in digits of 32 bits.
    let whole = |root: u128| {
        let digits = [root, root >> 32, root >> 64].map(|digit| digit & 0xFFFF_FFFF);
        let mut product = vec![1_u128];
        for _ in 0..power {
            let mut next = vec![0_u128; product.len() + digits.len()];
            for (at, a) in product.iter().enumerate() {
                for (place, b) in next.iter_mut().skip(at).zip(digits) {
                    *place += a * b;
                }
            }
            let mut carried = 0;
            for digit in &mut next {
                carried += *digit;
                *digit = carried & 0xFFFF_FFFF;
                carried >>= 32;
            }
            product = next;
        }
        product
            .iter()
            .skip(2 * power)
            .rev()
            .fold(0, |out, digit| out << 32 | digit)
    };
    let mut root = 0_u128;
    for bit in (0..70).rev() {
        if whole(root | 1 << bit) < n {
            root |= 1 << bit;
        }
    }
    u64::try_from(root & u128::from(u64::MAX)).unwrap_or(0)
}

/// What SHA-512 and SHA-384 start with, and add in each round (FIPS 180-4, 4.2.3 and 5.3): SHA-256 takes the first half
/// of each.
struct Constants {
    start: [u64; 8],
    start_384: [u64; 8],
    rounds: Vec<u64>,
}

static CONSTANTS: LazyLock<Constants> = LazyLock::new(|| {
    let primes = primes(80);
    let roots = |skip: usize| {
        let mut roots = primes.iter().skip(skip).map(|n| fraction(*n, 2));
        std::array::from_fn(|_| roots.next().unwrap_or(0))
    };
    Constants {
        start: roots(0),
        start_384: roots(8),
        rounds: primes.iter().map(|n| fraction(*n, 3)).collect(),
    }
});

/// SHA-256, SHA-384 or SHA-512, by how many `bits` it gives.
pub(super) fn sha2(bits: usize, data: &[u8]) -> Vec<u8> {
    // The same steps for all three, on words of 32 or of 64 bits, which here are the high end of 64.
    let short = bits == 256;
    let (size, rounds) = if short { (4, 64) } else { (8, 80) };
    let keep = |n: u64| if short { n >> 32 << 32 } else { n };
    let turn = |n: u64, by: u32| {
        if short {
            let n = u32::try_from(n >> 32).unwrap_or(0).rotate_right(by);
            u64::from(n) << 32
        } else {
            n.rotate_right(by)
        }
    };
    let turns: [[u32; 3]; 4] = if short {
        [[7, 18, 3], [17, 19, 10], [6, 11, 25], [2, 13, 22]]
    } else {
        [[1, 8, 7], [19, 61, 6], [14, 18, 41], [28, 34, 39]]
    };
    let [small_0, small_1, big_1, big_0] = turns;
    let small = |n: u64, [a, b, c]: [u32; 3]| turn(n, a) ^ turn(n, b) ^ keep(n >> c);
    let big = |n: u64, [a, b, c]: [u32; 3]| turn(n, a) ^ turn(n, b) ^ turn(n, c);

    let mut padded = data.to_vec();
    padded.push(0x80);
    let block = 16 * size;
    padded.resize((padded.len() + 2 * size).next_multiple_of(block) - 8, 0);
    padded.extend((8 * data.len() as u64).to_be_bytes());

    let constants = &*CONSTANTS;
    let mut state = if bits == 384 {
        constants.start_384
    } else {
        constants.start
    }
    .map(keep);
    for block in padded.chunks(block) {
        let word = |bytes: &[u8]| bytes.iter().fold(0, |n, b| n << 8 | u64::from(*b)) << (64 - 8 * size);
        let mut words: Vec<u64> = block.chunks(size).map(word).collect();
        while words.len() < rounds {
            let back = |by: usize| words.get(words.len() - by).copied().unwrap_or(0);
            let next = small(back(2), small_1).wrapping_add(back(7));
            words.push(next.wrapping_add(small(back(15), small_0)).wrapping_add(back(16)));
        }
        let mut now = state;
        for (word, constant) in words.iter().zip(&constants.rounds) {
            // The standard calls them a to h.
            let [first, second, third, fourth, fifth, sixth, seventh, eighth] = &mut now;
            let choice = (*fifth & *sixth) ^ (!*fifth & *seventh);
            let one = eighth.wrapping_add(big(*fifth, big_1)).wrapping_add(choice);
            let one = one.wrapping_add(keep(*constant)).wrapping_add(*word);
            let majority = (*first & *second) ^ (*first & *third) ^ (*second & *third);
            *fourth = fourth.wrapping_add(one);
            *eighth = one.wrapping_add(big(*first, big_0)).wrapping_add(majority);
            now.rotate_right(1);
        }
        for (sum, n) in state.iter_mut().zip(now) {
            *sum = sum.wrapping_add(n);
        }
    }
    let bytes = state.iter().flat_map(|n| n.to_be_bytes().into_iter().take(size));
    bytes.take(bits / 8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        bytes.iter().fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
    }

    /// The examples of the standards: FIPS 180-4, FIPS 197 and RFC 6229.
    #[test]
    fn published_examples() {
        assert_eq!(
            hex(&sha2(256, b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha2(384, b"abc")),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
        assert_eq!(
            hex(&sha2(512, b"abc")),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
        // As long as makes the padding a block of its own.
        assert_eq!(
            hex(&sha2(256, b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        let plain: Block = std::array::from_fn(|i| 0x11 * u8::try_from(i).unwrap());
        for (size, enciphered) in [
            (16, "69c4e0d86a7b0430d8cdb78070b4c55a"),
            (32, "8ea2b7ca516745bfeafc49904b496089"),
        ] {
            let aes = Aes::new(&(0..size).collect::<Vec<u8>>());
            let made = aes.encrypt(plain);
            assert_eq!(hex(&made), enciphered);
            assert_eq!(aes.decrypt(made), plain);
        }
        assert_eq!(
            hex(&rc4(&[1, 2, 3, 4, 5], &[0; 16])),
            "b2396305f03dc027ccc3524a0a1118a8"
        );
    }

    #[test]
    fn chains() {
        let aes = Aes::new(&[7; 16]);
        let mut text = b"forty bytes of text, and eight of paddin".to_vec();
        text.extend([8; 8]);
        let sealed = aes.encrypt_chain([9; 16], &text);
        let whole = [&[9; 16][..], &sealed].concat();
        assert_eq!(aes.open(&whole), text.get(..40).unwrap());
        assert_eq!(aes.decrypt_chain([9; 16], &sealed), text);
        assert_eq!(aes.open(b"short"), b"");
        // Padding that is none stays.
        let sealed = aes.encrypt_chain([0; 16], &[0; 16]);
        assert_eq!(aes.open(&[&[0; 16][..], &sealed].concat()), [0; 16]);
    }
}
