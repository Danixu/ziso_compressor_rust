use std::io::{self, Read, Write};

/// Fixed staging size for index I/O. It keeps peak memory independent of the
/// archive size: no full `u8` copy of the whole `Vec<u32>` is needed.
const INDEX_CHUNK_BYTES: usize = 64 * 1024;

/// Writes little-endian `u32` entries in bounded chunks instead of building a
/// second, full-size `Vec<u8>`.
pub fn write_u32_table<W: Write>(writer: &mut W, data: &[u32]) -> io::Result<()> {
    let mut chunk = vec![0u8; INDEX_CHUNK_BYTES];
    for values in data.chunks(INDEX_CHUNK_BYTES / 4) {
        let used = values.len() * 4;
        for (slot, value) in chunk[..used].as_chunks_mut::<4>().0.iter_mut().zip(values) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
        writer.write_all(&chunk[..used])?;
    }
    Ok(())
}

/// Reads `count` little-endian `u32` entries in bounded chunks, appending them
/// directly to the returned table.
pub fn read_u32_table<R: Read>(reader: &mut R, count: usize) -> io::Result<Vec<u32>> {
    let total_bytes = count
        .checked_mul(4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "index table size overflow"))?;
    let mut table = Vec::with_capacity(count);
    let mut chunk = vec![0u8; INDEX_CHUNK_BYTES];
    let mut remaining = total_bytes;
    while remaining > 0 {
        let n = remaining.min(chunk.len());
        reader.read_exact(&mut chunk[..n])?;
        table.extend(u8_from_disk_to_u32(&chunk[..n]));
        remaining -= n;
    }
    Ok(table)
}

fn u8_from_disk_to_u32(data: &[u8]) -> Vec<u32> {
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
    use super::{padding_calculator, read_u32_table, write_u32_table};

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
    fn u32_table_roundtrips_across_chunk_boundaries() {
        // More than one 64 KiB chunk (16 Ki entries) to exercise the loop.
        let values: Vec<u32> = (0..20_000).map(|i| 0x8000_0000 ^ (i * 7919)).collect();
        let mut bytes = Vec::new();
        write_u32_table(&mut bytes, &values).unwrap();
        assert_eq!(bytes.len(), values.len() * 4);

        let decoded = read_u32_table(&mut bytes.as_slice(), values.len()).unwrap();
        assert_eq!(decoded, values);

        // A truncated index must fail instead of yielding a short table.
        let mut truncated = &bytes[..bytes.len() - 1];
        assert!(read_u32_table(&mut truncated, values.len()).is_err());
    }

    #[test]
    fn empty_u32_table_roundtrips() {
        let mut bytes = Vec::new();
        write_u32_table(&mut bytes, &[]).unwrap();
        assert!(bytes.is_empty());
        assert!(read_u32_table(&mut bytes.as_slice(), 0).unwrap().is_empty());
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
