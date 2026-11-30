//! Regression for P0: the out-of-order buffer must not overwrite a live block.
//!
//! A `Vec<Option<Chunk>>` indexed by `id % queue_size` loses blocks when the
//! window of in-flight IDs is wider than `queue_size` (e.g. `--queue-size 1`
//! with several workers). This test does not rely on a lucky schedule: it
//! enables debug logs, requires at least one observed out-of-order delivery,
//! and only then accepts the roundtrip as evidence.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_ATTEMPTS: usize = 8;
const REORDER_LOG: &str = "was not expected right now";

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn pseudo_random_bytes(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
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
    let dir = TempDir::with_prefix("ziso-reorder-").unwrap();
    let input = dir.path().join("input.iso");
    let compressed = dir.path().join("output.zso");
    let output = dir.path().join("restored.iso");

    let mut saw_reorder = false;
    for attempt in 0..MAX_ATTEMPTS {
        // 16 MiB of incompressible data (~8192 blocks) with a one-slot queue.
        let data = pseudo_random_bytes(TOTAL_BYTES, attempt as u64);
        fs::write(&input, &data).unwrap();

        let compress = Command::new(ziso())
            .env("RUST_LOG", "debug")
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
            "compression failed on attempt {attempt}: {}",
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
            "decompression failed on attempt {attempt}: {}",
            String::from_utf8_lossy(&decompress.stderr)
        );

        let restored = fs::read(&output).unwrap();
        assert_eq!(
            restored.len(),
            data.len(),
            "output length changed on attempt {attempt}"
        );
        assert_eq!(
            restored, data,
            "blocks were written in the wrong order on attempt {attempt}"
        );

        let logs = String::from_utf8_lossy(&compress.stderr);
        if logs.contains(REORDER_LOG) {
            saw_reorder = true;
            break;
        }
    }

    assert!(
        saw_reorder,
        "no out-of-order delivery was observed in {MAX_ATTEMPTS} attempts; the regression test would be vacuous"
    );
}
