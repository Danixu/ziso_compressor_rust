// Constants
pub const QUEUE_SIZE: usize = 32;
pub const QUEUE_TRANSFER_SIZE: usize = 2 * 1024 * 1024;
pub const LZ4_MAX_ACCELERATION: i32 = 64;

/// Block sizes accepted by this tool, enforced both by the CLI and by the ZSO reader.
///
/// PCSX2 and the reference ZSO readers require a power of two of at least one
/// DVD sector, so non-powers such as 6144 are rejected even though they are
/// multiples of 2048. The upper bound is this tool's allocation limit, not a
/// format limit.
pub const MIN_BLOCK_SIZE: u32 = 2048;
pub const MAX_BLOCK_SIZE: u32 = 131072;

pub fn is_valid_block_size(size: u32) -> bool {
    (MIN_BLOCK_SIZE..=MAX_BLOCK_SIZE).contains(&size) && size.is_power_of_two()
}

/// Minimum saving required to store a block as LZ4 instead of raw.
///
/// `original_size` and `stored_size` are the sizes actually written, including
/// alignment padding. A block is compressed only if it is strictly smaller and
/// the saving meets the selected threshold.
#[derive(Clone, Copy, Debug)]
pub enum MinSavings {
    Bytes(u64),
    Percent(f64),
}

impl MinSavings {
    pub fn is_met(&self, original_size: usize, stored_size: usize) -> bool {
        if stored_size >= original_size {
            return false;
        }

        let saved = original_size - stored_size;
        match self {
            Self::Bytes(required) => (saved as u64) >= *required,
            Self::Percent(percent) => {
                if *percent <= 0.0 {
                    true
                } else {
                    (saved as f64) >= (original_size as f64) * *percent / 100.0
                }
            }
        }
    }
}

/// Maps LZ4 compression level (1-12) to LZ4 *acceleration* `1..=LZ4_MAX_ACCELERATION`.
///
/// Level 1 -> max acceleration, level 12 -> min acceleration. **Never 0**: LZ4
/// would clamp `acceleration <= 0` to 1 internally, but we mustn't pass or
/// display 0. Single source used by `compressor` and `print_operation_info`.
pub fn lz4_acceleration(level: i32) -> i32 {
    let raw = LZ4_MAX_ACCELERATION - (level - 1) * LZ4_MAX_ACCELERATION / 11;
    raw.clamp(1, LZ4_MAX_ACCELERATION)
}

// The highest bit of an index entry marks an uncompressed block. The lower 31
// bits store the block position shifted by the header's pos_shift.
pub const INDEX_POSITION_MASK: u32 = 0x7FFF_FFFF;
pub const INDEX_UNCOMPRESSED_FLAG: u32 = 0x8000_0000;

/// Chunk sent from the reader to workers (P3 "Separate message types").
#[derive(Debug)]
pub struct InputChunk {
    pub id: usize,
    pub data: Vec<u8>,
}

/// Block sent from workers to the writer.
#[derive(Debug)]
pub struct OutputChunk {
    pub id: usize,
    /// Index of the first block contained in this message. The decompressor uses
    /// it to calculate the real (unpadded) size of each block.
    pub start_block: usize,
    pub compressed: Vec<bool>,
    pub blocksize: Vec<u32>,
    pub data: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn min_savings_requires_smaller_output_and_threshold() {
        assert!(MinSavings::Bytes(1).is_met(2048, 2047));
        assert!(!MinSavings::Bytes(1).is_met(2048, 2048));
        assert!(!MinSavings::Bytes(1).is_met(2048, 2049));
        assert!(MinSavings::Bytes(100).is_met(2048, 1948));
        assert!(!MinSavings::Bytes(100).is_met(2048, 1949));
        assert!(MinSavings::Percent(1.0).is_met(100, 99));
        assert!(!MinSavings::Percent(1.0).is_met(100, 99 + 1));
        assert!(MinSavings::Percent(0.0).is_met(2048, 2047));
        assert!(!MinSavings::Percent(0.0).is_met(2048, 2048));
    }

    /// `--nohc` acceleration is always `>= 1`, never 0, `<= LZ4_MAX_ACCELERATION`.
    #[test]
    fn lz4_acceleration_is_clamped_and_monotonic() {
        assert_eq!(lz4_acceleration(1), LZ4_MAX_ACCELERATION); // level 1 -> max acceleration
        assert_eq!(lz4_acceleration(12), 1); // level 12 (`--nohc`) -> 1, NOT 0
        for level in 1..=12 {
            let a = lz4_acceleration(level);
            assert!(a >= 1, "level {level}: acceleration {a} must be >= 1");
            assert!(
                a <= LZ4_MAX_ACCELERATION,
                "level {level}: acceleration {a} must be <= MAX"
            );
        }
        // non-increasing in level, and clamped outside 1..=12
        assert!(lz4_acceleration(1) >= lz4_acceleration(12));
        assert_eq!(lz4_acceleration(0), LZ4_MAX_ACCELERATION);
        assert_eq!(lz4_acceleration(100), 1);
    }
}
