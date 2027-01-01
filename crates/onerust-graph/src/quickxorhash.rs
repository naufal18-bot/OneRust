use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

const WIDTH_BITS: usize = 160;
const WIDTH_BYTES: usize = WIDTH_BITS / 8; // 20 bytes
const SHIFT: u64 = 11;

/// Clean-room Microsoft QuickXorHash state (`160`-bit circular XOR + length tail).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickXorPartial {
    state: [u8; WIDTH_BYTES],
    next_offset: u64,
}

impl Default for QuickXorPartial {
    fn default() -> Self {
        Self::new()
    }
}

impl QuickXorPartial {
    /// Creates a new accumulator starting at byte offset `0`.
    pub fn new() -> Self {
        Self::new_at_offset(0)
    }

    /// Creates a partial accumulator seeded at an arbitrary `byte_offset` in a file.
    ///
    /// Because XOR is associative and commutative, chunk states computed at arbitrary
    /// offsets can be combined in any order via [`QuickXorPartial::merge`].
    pub fn new_at_offset(byte_offset: u64) -> Self {
        Self {
            state: [0u8; WIDTH_BYTES],
            next_offset: byte_offset,
        }
    }

    /// Feeds bytes starting at `self.next_offset`.
    pub fn update(&mut self, data: &[u8]) {
        // Precompute starting bit position modulo 160 and step by 11 bits per byte.
        let mut bit_pos = ((self.next_offset as u128 * SHIFT as u128) % WIDTH_BITS as u128) as usize;
        for &b in data {
            let byte_idx = bit_pos >> 3;
            let bit_off = bit_pos & 7;
            self.state[byte_idx] ^= b << bit_off;
            if bit_off > 0 {
                let next_idx = if byte_idx + 1 == WIDTH_BYTES { 0 } else { byte_idx + 1 };
                self.state[next_idx] ^= b >> (8 - bit_off);
            }
            bit_pos += SHIFT as usize;
            if bit_pos >= WIDTH_BITS {
                bit_pos -= WIDTH_BITS;
            }
        }
        self.next_offset += data.len() as u64;
    }

    /// XOR-merges another partial state (representing a disjoint byte range) into `self`.
    pub fn merge(&mut self, other: &Self) {
        for (dst, src) in self.state.iter_mut().zip(other.state.iter()) {
            *dst ^= *src;
        }
    }

    /// Returns the raw 20-byte XOR state before length finalization.
    pub fn raw_state(&self) -> [u8; WIDTH_BYTES] {
        self.state
    }

    /// Finalizes the digest using `total_len` (XORed little-endian into bytes `12..20`).
    pub fn finalize_with_len(&self, total_len: u64) -> [u8; WIDTH_BYTES] {
        let mut out = self.state;
        let len_bytes = total_len.to_le_bytes();
        for (dst, src) in out[WIDTH_BYTES - 8..].iter_mut().zip(len_bytes.iter()) {
            *dst ^= *src;
        }
        out
    }

    /// Finalizes and Base64-encodes the QuickXorHash string matching Graph API format.
    pub fn finalize_base64_with_len(&self, total_len: u64) -> String {
        let digest = self.finalize_with_len(total_len);
        STANDARD.encode(digest)
    }
}

/// Streaming single-pass QuickXorHash builder starting at offset `0`.
#[derive(Debug, Clone, Default)]
pub struct QuickXorHasher {
    inner: QuickXorPartial,
    total_len: u64,
}

impl QuickXorHasher {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
        self.total_len += data.len() as u64;
    }

    pub fn finalize(self) -> [u8; WIDTH_BYTES] {
        self.inner.finalize_with_len(self.total_len)
    }

    pub fn finalize_base64(self) -> String {
        self.inner.finalize_base64_with_len(self.total_len)
    }
}

/// Computes the Base64 QuickXorHash of an in-memory slice.
pub fn quick_xor_hash_bytes(data: &[u8]) -> String {
    let mut hasher = QuickXorHasher::new();
    hasher.update(data);
    hasher.finalize_base64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_published_quickxorhash_vectors() {
        let vectors = [
            ("", "AAAAAAAAAAAAAAAAAAAAAAAAAAA="),
            ("Sg==", "SgAAAAAAAAAAAAAAAQAAAAAAAAA="),
            ("tbQ=", "taAFAAAAAAAAAAAAAgAAAAAAAAA="),
            ("0pZP", "0rDEEwAAAAAAAAAAAwAAAAAAAAA="),
            ("jRRDVA==", "jaDAEKgAAAAAAAAABAAAAAAAAAA="),
            ("eAV52qE=", "eChAHrQRCgAAAAAABQAAAAAAAAA="),
            ("vPgoDjOfO6fm71RxLw==", "vMAHChwwg0/s4BTmdQcV4vACAAA="),
            ("T6LYJIfDh81JrAK309H2JMJTXis=", "zBTHrspn3mEcohlJdIUAbjGNaNg="),
        ];

        for (in_b64, expected_b64) in vectors {
            let input = if in_b64.is_empty() {
                Vec::new()
            } else {
                STANDARD.decode(in_b64).unwrap()
            };
            assert_eq!(quick_xor_hash_bytes(&input), expected_b64, "vector {in_b64}");
        }
    }

    #[test]
    fn out_of_order_partial_chunks_match_sequential_hash() {
        let len = 5 * 1024 * 1024 + 12345;
        let data: Vec<u8> = (0..len).map(|i| ((i * 31 + 7) % 251) as u8).collect();
        let expected = quick_xor_hash_bytes(&data);

        let chunk_size = 256 * 1024;
        let mut partials = Vec::new();
        for (idx, chunk) in data.chunks(chunk_size).enumerate() {
            let offset = (idx * chunk_size) as u64;
            let mut partial = QuickXorPartial::new_at_offset(offset);
            partial.update(chunk);
            partials.push(partial);
        }

        // Merge in reverse order to prove commutativity and associativity.
        let mut combined = QuickXorPartial::new();
        for p in partials.iter().rev() {
            combined.merge(p);
        }
        assert_eq!(
            combined.finalize_base64_with_len(data.len() as u64),
            expected
        );
    }
}
