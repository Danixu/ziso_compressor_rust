//! `criterion` benchmarks driven through the built binary.
//!
//! `ziso` is a binary crate (no `src/lib.rs`), so each iteration invokes the
//! executable. Compare glibc vs MUSL with `cargo bench` and
//! `cargo bench --target x86_64-unknown-linux-musl` (needs the musl toolchain).
//! Both compression and decompression assert the child succeeded, so a broken
//! binary cannot appear "faster" by failing early.

use criterion::{Criterion, criterion_group, criterion_main};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const INPUT_SIZE: usize = 8 * 1024 * 1024;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn make_input(dir: &Path) -> PathBuf {
    let input = dir.join("bench.iso");
    let mut data = Vec::with_capacity(INPUT_SIZE);
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for i in 0..INPUT_SIZE {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        // mix incompressible + compressible
        data.push(if i % 2 == 0 { 0 } else { z as u8 });
    }
    fs::write(&input, &data).unwrap();
    input
}

fn run(input: &Path, output: &Path, decompress: bool) {
    let mut cmd = Command::new(ziso());
    cmd.args([
        input.to_str().unwrap(),
        output.to_str().unwrap(),
        "--force",
        "--quiet",
        "--threads",
        "4",
    ]);
    if decompress {
        cmd.arg("--decompress");
    } else {
        cmd.args(["--nohc", "-l", "1"]);
    }
    let status = cmd.status().unwrap();
    assert!(
        status.success(),
        "ziso {} failed: {status}",
        if decompress {
            "decompression"
        } else {
            "compression"
        }
    );
}

fn bench_compress(c: &mut Criterion) {
    // `TempDir` removes the multi-MiB fixtures even if an assertion panics.
    let dir = TempDir::with_prefix("ziso-bench-").unwrap();
    let input = make_input(dir.path());
    let zso = dir.path().join("bench.zso");
    let restored = dir.path().join("restored.iso");

    // Prepare the archive once so the decompression benchmark always has a
    // valid input, regardless of benchmark iteration order.
    run(&input, &zso, false);
    assert!(fs::metadata(&zso).unwrap().len() > 0);

    c.bench_function("compress_8mib_nohc", |b| {
        b.iter(|| run(&input, &zso, false))
    });
    c.bench_function("decompress_8mib_nohc", |b| {
        b.iter(|| run(&zso, &restored, true))
    });

    assert_eq!(
        fs::metadata(&restored).unwrap().len(),
        INPUT_SIZE as u64,
        "bench binary did not restore the full input"
    );
}

criterion_group!(benches, bench_compress);
criterion_main!(benches);
