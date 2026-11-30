//! Deterministic fuzzing of the ZSO parser/decompressor without `cargo-fuzz`.
//!
//! Every mutation is fed to the binary with an explicit `--decompress`, so a
//! mutated magic byte cannot accidentally turn the test into a compression
//! run. The child is bounded by a timeout, and any successful decode must
//! produce exactly the `original_size` declared in the (possibly mutated)
//! header. Two baselines are exercised: one raw stored block and one real
//! LZ4-compressed block.

use lzzzz::{lz4, lz4_hc};
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

/// Deterministic PRNG (splitmix64) for reproducible fuzzing.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn header(original_size: u64, block_size: u32) -> [u8; 24] {
    let mut h = [0u8; 24];
    h[0..4].copy_from_slice(b"ZISO");
    h[4..8].copy_from_slice(&24u32.to_le_bytes());
    h[8..16].copy_from_slice(&original_size.to_le_bytes());
    h[16..20].copy_from_slice(&block_size.to_le_bytes());
    h[20] = 1; // v1
    h[21] = 0; // pos_shift
    h
}

/// Minimal valid ZSO v1 with one raw 2048-byte block (bit 31 set).
fn raw_baseline() -> Vec<u8> {
    const BS: usize = 2048;
    let index_end = 24 + 8;
    let data_end = index_end + BS;
    let mut v = header(BS as u64, BS as u32).to_vec();
    v.extend_from_slice(&(((index_end as u32) | 0x8000_0000).to_le_bytes()));
    v.extend_from_slice(&(data_end as u32).to_le_bytes());
    v.extend_from_slice(&[0u8; BS]);
    v
}

/// Minimal valid ZSO v1 with one real LZ4-compressed block (bit 31 clear).
fn compressed_baseline() -> Vec<u8> {
    const BS: usize = 2048;
    let original = vec![0xAA; BS];
    let mut compressed = vec![0u8; lz4::max_compressed_size(BS)];
    let compressed_size = lz4_hc::compress(&original, &mut compressed, 12).unwrap();
    assert!(compressed_size < BS);

    let index_end = 24 + 8;
    let data_end = index_end + compressed_size;
    let mut v = header(BS as u64, BS as u32).to_vec();
    v.extend_from_slice(&(index_end as u32).to_le_bytes());
    v.extend_from_slice(&(data_end as u32).to_le_bytes());
    v.extend_from_slice(&compressed[..compressed_size]);
    v
}

/// Runs one bounded decompression. `try_wait` avoids a blocking `wait()` that
/// could hang forever on a malformed file.
fn run_decompress(input: &Path, output: &Path) -> std::process::Output {
    let mut child = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            output.to_str().unwrap(),
            "--force",
            "--decompress",
            "--quiet",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait().unwrap() {
            Some(_) => return child.wait_with_output().unwrap(),
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("decompression timed out for {}", input.display());
            }
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
}

fn fuzz_baseline(label: &str, baseline: &[u8], iterations: usize) {
    let dir = TempDir::with_prefix(format!("ziso-fuzz-{label}-")).unwrap();
    let mut state: u64 = if label == "raw" {
        0xDEAD_BEEF
    } else {
        0x0BAD_F00D
    };

    for iteration in 0..iterations {
        let mut data = baseline.to_vec();

        match iteration % 5 {
            0 => {
                let flips = (next(&mut state) % 16) + 1;
                for _ in 0..flips {
                    let i = (next(&mut state) as usize) % data.len();
                    data[i] = next(&mut state) as u8;
                }
            }
            1 => {
                let cut = (next(&mut state) as usize) % data.len();
                data.truncate(cut);
            }
            2 => {
                let extra = (next(&mut state) % 64) as usize;
                for _ in 0..extra {
                    data.push(next(&mut state) as u8);
                }
            }
            3 => {
                let val = next(&mut state).to_le_bytes();
                let field = [8usize, 16, 20, 4];
                let off = field[(next(&mut state) as usize) % field.len()];
                let end = (off + 8).min(data.len());
                data[off..end].copy_from_slice(&val[..end - off]);
            }
            _ => {
                for b in data.iter_mut().skip(4) {
                    *b = next(&mut state) as u8;
                }
            }
        }

        let input = dir.path().join("fuzz.zso");
        let output = dir.path().join("fuzz.iso");
        fs::write(&input, &data).unwrap();
        let _ = fs::remove_file(&output);

        let out = run_decompress(&input, &output);
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !combined.contains("panicked"),
            "{label} iteration {iteration}: parser panicked!\n{combined}"
        );

        let declared = if data.len() >= 16 {
            u64::from_le_bytes(data[8..16].try_into().unwrap())
        } else {
            0
        };
        if out.status.success() {
            let actual = fs::metadata(&output).map(|m| m.len()).unwrap_or(0);
            assert_eq!(
                actual, declared,
                "{label} iteration {iteration}: successful decode produced {actual} bytes, header declares {declared}"
            );
        } else {
            let actual = fs::metadata(&output).ok().map(|m| m.len()).unwrap_or(0);
            assert_eq!(
                actual, 0,
                "{label} iteration {iteration}: failed decode left {actual} bytes of output"
            );
        }

        // No leftover atomic temp on any outcome.
        assert!(
            !fs::read_dir(dir.path())
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().starts_with("fuzz.iso.tmp")),
            "{label} iteration {iteration}: leftover temp"
        );
    }
}

#[test]
fn parser_never_panics_on_malformed_raw_zso() {
    fuzz_baseline("raw", &raw_baseline(), 200);
}

#[test]
fn parser_never_panics_on_malformed_compressed_zso() {
    fuzz_baseline("compressed", &compressed_baseline(), 200);
}
