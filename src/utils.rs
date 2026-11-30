pub fn u32_to_disk_u8(data: &[u32]) -> Vec<u8> {
    // Pre-allocate exact size; accept any slice, not just `&Vec<u32>`.
    let mut output: Vec<u8> = Vec::with_capacity(data.len() * 4);
    for value in data {
        output.extend_from_slice(&value.to_le_bytes());
    }
    output
}

pub fn u8_from_disk_to_u32(data: &[u8]) -> Vec<u32> {
    data.as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk))
        .collect()
}

/// Rounds `position` up to the next multiple of `1 << pos_shift`.
///
/// An invalid shift (>= 64) leaves the position unchanged instead of panicking;
/// the ZSO header validation is responsible for rejecting those files.
pub fn padding_calculator(pos_shift: u8, position: u64) -> u64 {
    let Some(alignment) = 1u64.checked_shl(pos_shift as u32) else {
        return position;
    };

    // `position + alignment - 1` can overflow near `u64::MAX`. In that case
    // there is no larger aligned value to return; leaving the position
    // unchanged avoids a panic and a backwards seek.
    position
        .checked_add(alignment - 1)
        .map(|rounded| rounded & !(alignment - 1))
        .unwrap_or(position)
}

#[cfg(test)]
mod tests {
    use super::padding_calculator;

    #[test]
    fn padding_calculator_aligns_to_power_of_two() {
        assert_eq!(padding_calculator(0, 1234), 1234);
        assert_eq!(padding_calculator(1, 1234), 1234);
        assert_eq!(padding_calculator(1, 1235), 1236);
        assert_eq!(padding_calculator(2, 1234), 1236);
        assert_eq!(padding_calculator(2, 1236), 1236);
        assert_eq!(padding_calculator(3, 1234), 1240);
        assert_eq!(padding_calculator(4, 1234), 1248);
        assert_eq!(padding_calculator(3, 16_777_252), 16_777_256);
    }

    #[test]
    fn padding_calculator_result_is_aligned() {
        for pos_shift in 0..=4 {
            let alignment = 1u64 << pos_shift;
            for position in [0, 1, 23, 24, 1234, 16_777_252, 16_777_253] {
                let padded = padding_calculator(pos_shift, position);
                assert!(padded >= position);
                assert_eq!(
                    padded % alignment,
                    0,
                    "pos_shift={pos_shift} position={position}"
                );
            }
        }
    }

    #[test]
    fn padding_calculator_invalid_shift_does_not_panic() {
        assert_eq!(padding_calculator(64, 1234), 1234);
    }

    #[test]
    fn padding_calculator_does_not_overflow_near_u64_max() {
        // The old `div_ceil(alignment) * alignment` overflowed in debug builds.
        assert_eq!(padding_calculator(1, u64::MAX), u64::MAX);
        assert_eq!(padding_calculator(4, u64::MAX - 15), u64::MAX - 15);
        assert_eq!(padding_calculator(4, u64::MAX - 16), u64::MAX - 15);
    }
}
