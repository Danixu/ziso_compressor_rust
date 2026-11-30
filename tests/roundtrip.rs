use std::fs;
use std::process::Command;
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

/// Deterministic high-entropy bytes (splitmix64). LZ4 cannot compress these, so
/// the compressor stores the first block as raw data (bit 31 set in the index).
fn pseudo_random_bytes(len: usize) -> Vec<u8> {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        out.push(z as u8);
    }
    out
}

#[test]
fn incompressible_first_block_roundtrips() {
    let dir = TempDir::with_prefix("ziso-test-").unwrap();

    let input = dir.path().join("input.iso");
    let compressed = dir.path().join("output.zso");
    let output = dir.path().join("output.iso");

    let data = pseudo_random_bytes(1024 * 1024);
    fs::write(&input, &data).unwrap();

    let status = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            compressed.to_str().unwrap(),
            "--threads",
            "2",
        ])
        .status()
        .unwrap();
    assert!(status.success(), "compression failed");

    // The first block must have been stored uncompressed. This is what used to
    // make the decompressor reject the file because it did not mask bit 31.
    let zso = fs::read(&compressed).unwrap();
    let first_entry = u32::from_le_bytes(zso[24..28].try_into().unwrap());
    assert!(
        first_entry & 0x8000_0000 != 0,
        "test data was unexpectedly compressible; first block was not stored raw"
    );

    let status = Command::new(ziso())
        .args([compressed.to_str().unwrap(), output.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(status.success(), "decompression failed");

    assert_eq!(fs::read(&output).unwrap(), data, "roundtrip mismatch");
}

/// The active roundtrips used multiples of 2048; a short final block must not
/// inherit padding from the previous block or extend the restored file.
#[test]
fn partial_last_block_roundtrips() {
    const BLOCK_SIZE: usize = 2048;
    const LEN: usize = 2 * BLOCK_SIZE + 777;

    let dir = TempDir::with_prefix("ziso-partial-").unwrap();
    let input = dir.path().join("input.iso");
    let compressed = dir.path().join("output.zso");
    let output = dir.path().join("output.iso");
    let data = pseudo_random_bytes(LEN);
    fs::write(&input, &data).unwrap();

    let compress = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            compressed.to_str().unwrap(),
            "--force",
            "--nohc",
            "-l",
            "1",
            "--threads",
            "2",
        ])
        .status()
        .unwrap();
    assert!(compress.success(), "compression failed");

    let zso = fs::read(&compressed).unwrap();
    assert_eq!(
        u64::from_le_bytes(zso[8..16].try_into().unwrap()),
        LEN as u64,
        "header original_size mismatch"
    );
    // 3 blocks (2 full + 1 partial) plus the EOF entry at index 3.
    let last = u32::from_le_bytes(zso[(24 + 3 * 4)..(24 + 4 * 4)].try_into().unwrap());
    assert_eq!(
        last & 0x7FFF_FFFF,
        zso.len() as u32,
        "EOF index entry must point to the end of the archive"
    );

    let decompress = Command::new(ziso())
        .args([compressed.to_str().unwrap(), output.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(decompress.success(), "decompression failed");
    let restored = fs::read(&output).unwrap();
    assert_eq!(restored.len(), LEN, "partial block changed the output size");
    assert_eq!(restored, data, "partial block was corrupted");
}
