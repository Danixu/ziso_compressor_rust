//! `criterion` benchmarks (P2 #8). Replaces manual numbers in README.
//!
//! `ziso` is a binary crate (no `src/lib.rs`), so we drive the built binary
//! with `Command`. Compare glibc vs MUSL with `cargo bench` +
//! `cargo bench --target x86_64-unknown-linux-musl` (needs `musl` toolchain).
//!
//! NOTE: P2 #8 is about *investigating MUSL slowness*; these benches give
//! reproducible numbers instead of the manual "12x" in README, but they don't
//! by themselves prove a cause.
use criterion::{Criterion, criterion_group, criterion_main};
use std::process::Command;

fn ziso() -> &'static str {
    env!("CARGO_BIN_EXE_ziso")
}

fn make_input(dir: &std::path::Path) -> std::path::PathBuf {
    let input = dir.join("bench.iso");
    // ~8 MiB of mixed data
    let mut data = Vec::with_capacity(8 * 1024 * 1024);
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    for i in 0..(8 * 1024 * 1024) {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        // mix incompressible + compressible
        data.push(if i % 2 == 0 { 0 } else { z as u8 });
    }
    std::fs::write(&input, &data).unwrap();
    input
}

fn bench_compress(c: &mut Criterion) {
    let dir = std::env::temp_dir().join(format!("ziso-bench-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = make_input(&dir);
    let output = dir.join("bench.zso");

    c.bench_function("compress_8mib_nohc", |b| {
        b.iter(|| {
            let _ = Command::new(ziso())
                .args([
                    input.to_str().unwrap(),
                    output.to_str().unwrap(),
                    "--force",
                    "--nohc",
                    "-l",
                    "1",
                    "--threads",
                    "4",
                ])
                .status();
        })
    });

    let _ = std::fs::remove_dir_all(&dir);
}

criterion_group!(benches, bench_compress);
criterion_main!(benches);
