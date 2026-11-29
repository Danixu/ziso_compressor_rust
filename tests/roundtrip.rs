use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn unique_dir(name: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("ziso-{}-{}-{}", name, std::process::id(), nanos))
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
    let dir = unique_dir("roundtrip");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("input.iso");
    let compressed = dir.join("output.zso");
    let output = dir.join("output.iso");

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

    fs::remove_dir_all(&dir).unwrap();
}
