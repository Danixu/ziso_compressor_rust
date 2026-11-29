use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn unique_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("ziso-{}-{}-{}", name, std::process::id(), nanos))
}

/// Deterministic high-entropy bytes (splitmix64); incompressible.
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

/// Reproduction of P0 "Archivos >2 GB: los bloques crudos meten padding en la
/// salida": a sparse file just over 2 GiB whose last block is incompressible,
/// so it is stored raw. The compressor pads every stored block to `1 <<
/// pos_shift`; the decompressor must not copy that padding into the output.
///
/// `#[ignore]` because it creates a >2 GB sparse input and a >2 GB output.
/// Run with `cargo test --test raw_block_padding -- --ignored`.
#[test]
#[ignore = "creates a >2 GB sparse file; run with `cargo test -- --ignored`"]
fn raw_last_block_padding_does_not_extend_output() {
    const ORIGINAL_SIZE: u64 = 2_147_484_583; // > 2 GiB
    const BLOCK_SIZE: u64 = 2048;

    let dir = unique_dir("raw-block-padding");
    fs::create_dir_all(&dir).unwrap();

    let input = dir.join("input.iso");
    let compressed = dir.join("output.zso");
    let output = dir.join("output.iso");

    let blocks = ORIGINAL_SIZE.div_ceil(BLOCK_SIZE);
    let last_block_size = (ORIGINAL_SIZE - (blocks - 1) * BLOCK_SIZE) as usize; // 935
    let last_block_offset = (blocks - 1) * BLOCK_SIZE; // 2,147,483,648
    assert_eq!(last_block_size, 935);

    // Sparse file of zeros, plus an incompressible tail inside the last block.
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&input)
        .unwrap();
    file.set_len(ORIGINAL_SIZE).unwrap();
    let tail = pseudo_random_bytes(last_block_size);
    file.seek(SeekFrom::Start(last_block_offset)).unwrap();
    file.write_all(&tail).unwrap();
    drop(file);

    let status = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            compressed.to_str().unwrap(),
            "--nohc",
            "-l",
            "1",
            "--threads",
            "8",
        ])
        .status()
        .unwrap();
    assert!(status.success(), "compression failed");

    let status = Command::new(ziso())
        .args([compressed.to_str().unwrap(), output.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(status.success(), "decompression failed");

    // The padding must not add anything at the end of the output.
    assert_eq!(
        fs::metadata(&output).unwrap().len(),
        ORIGINAL_SIZE,
        "output size mismatch"
    );

    let mut out = File::open(&output).unwrap();

    // The last block's real bytes are intact.
    out.seek(SeekFrom::Start(last_block_offset)).unwrap();
    let mut out_tail = vec![0u8; last_block_size];
    out.read_exact(&mut out_tail).unwrap();
    assert_eq!(out_tail, tail, "incompressible tail corrupted");

    // The byte right before the last block is untouched...
    out.seek(SeekFrom::Start(last_block_offset - 1)).unwrap();
    let mut prev = [0u8; 1];
    out.read_exact(&mut prev).unwrap();
    assert_eq!(prev[0], 0);

    // ...and nothing is appended after `original_size`.
    out.seek(SeekFrom::Start(ORIGINAL_SIZE)).unwrap();
    let mut nothing = [0u8; 1];
    assert_eq!(out.read(&mut nothing).unwrap(), 0);

    fs::remove_dir_all(&dir).unwrap();
}
