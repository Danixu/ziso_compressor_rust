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

/// An 18-byte LZ4 block that expands to 2048 zero bytes. The compressor pads
/// every stored block to `1 << pos_shift` (here 8), so the stored size is 24.
const ZERO_BLOCK_LZ4: [u8; 18] = [
    0x1f, 0x00, 0x01, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xee, 0x50, 0x00, 0x00, 0x00,
    0x00, 0x00,
];

/// Builds a ZSO whose header uses `pos_shift = 3`, so the index table ends at
/// offset 36 and the compressed data starts at offset 40. This exercises the
/// alignment padding between the index and the first block, which is only
/// present for files larger than 8 GiB when produced by the compressor.
fn synthetic_zso() -> Vec<u8> {
    let original_size: u64 = 4096;
    let block_size: u32 = 2048;
    let pos_shift: u8 = 3;
    let blocks = (original_size / block_size as u64) as usize;
    let alignment = 1usize << pos_shift;

    let index_end = 24 + (blocks + 1) * 4;
    let data_start = index_end.div_ceil(alignment) * alignment;

    let mut stored_block = ZERO_BLOCK_LZ4.to_vec();
    stored_block.resize(stored_block.len().div_ceil(alignment) * alignment, 0);

    let mut out = vec![0u8; data_start];
    out[0..4].copy_from_slice(b"ZISO");
    out[4..8].copy_from_slice(&24u32.to_le_bytes());
    out[8..16].copy_from_slice(&original_size.to_le_bytes());
    out[16..20].copy_from_slice(&block_size.to_le_bytes());
    out[20] = 1;
    out[21] = pos_shift;

    for i in 0..=blocks {
        let position = data_start + i * stored_block.len();
        let entry = (position >> pos_shift) as u32;
        out[24 + i * 4..28 + i * 4].copy_from_slice(&entry.to_le_bytes());
    }

    for _ in 0..blocks {
        out.extend_from_slice(&stored_block);
    }

    out
}

#[test]
fn decompresses_file_with_alignment_gap_before_data() {
    let dir = unique_dir("high-pos-shift");
    fs::create_dir_all(&dir).unwrap();

    let compressed = dir.join("input.zso");
    let output = dir.join("output.iso");

    let zso = synthetic_zso();
    // The index ends at 36 and the data starts at 40: there are 4 padding bytes.
    assert_eq!(zso.len(), 88);
    assert_eq!(&zso[36..40], &[0, 0, 0, 0]);
    fs::write(&compressed, &zso).unwrap();

    let status = Command::new(ziso())
        .args([
            compressed.to_str().unwrap(),
            output.to_str().unwrap(),
            "--threads",
            "2",
        ])
        .status()
        .unwrap();
    assert!(status.success(), "decompression failed");

    let data = fs::read(&output).unwrap();
    assert_eq!(data.len(), 4096);
    assert!(data.iter().all(|&b| b == 0));

    fs::remove_dir_all(&dir).unwrap();
}
