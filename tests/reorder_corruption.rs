//! Regression for P0: the out-of-order buffer must not overwrite a live block.
//!
//! A `Vec<Option<Chunk>>` indexed by `id % queue_size` loses blocks when the
//! window of in-flight IDs is wider than `queue_size` (e.g. `--queue-size 1`
//! with several workers). Use a small queue plus several threads so the IDs
//! interleave, then require an exact roundtrip.

use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn unique_dir() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("ziso-reorder-{}-{}", std::process::id(), nanos))
}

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
fn small_queue_with_many_workers_keeps_every_block() {
    let dir = unique_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.iso");
    let compressed = dir.join("output.zso");
    let output = dir.join("restored.iso");

    // 16 chunks of 2 MiB, incompressible so block order matters byte by byte.
    let data = pseudo_random_bytes(16 * 1024 * 1024);
    std::fs::write(&input, &data).unwrap();

    let compress = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            compressed.to_str().unwrap(),
            "--force",
            "--nohc",
            "--threads",
            "8",
            "--queue-size",
            "1",
        ])
        .output()
        .unwrap();
    assert!(
        compress.status.success(),
        "compression failed: {}",
        String::from_utf8_lossy(&compress.stderr)
    );

    let decompress = Command::new(ziso())
        .args([
            compressed.to_str().unwrap(),
            output.to_str().unwrap(),
            "--force",
            "--threads",
            "8",
            "--queue-size",
            "1",
        ])
        .output()
        .unwrap();
    assert!(
        decompress.status.success(),
        "decompression failed: {}",
        String::from_utf8_lossy(&decompress.stderr)
    );

    let restored = std::fs::read(&output).unwrap();
    assert_eq!(restored.len(), data.len(), "output length changed");
    assert_eq!(restored, data, "blocks were written in the wrong order");

    let _ = std::fs::remove_dir_all(&dir);
}
