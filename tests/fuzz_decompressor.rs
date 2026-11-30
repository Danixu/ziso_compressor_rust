use std::fs;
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

/// Deterministic PRNG (splitmix64) for reproducible fuzzing.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Minimal valid ZSO v1 (1 raw 2048-byte block, pos_shift=0).
fn baseline_zso() -> Vec<u8> {
    const BS: usize = 2048;
    let index_end = 24 + 8;
    let data_end = index_end + BS;
    let mut v = vec![0u8; index_end];
    v[0..4].copy_from_slice(b"ZISO");
    v[4..8].copy_from_slice(&24u32.to_le_bytes());
    v[8..16].copy_from_slice(&(BS as u64).to_le_bytes());
    v[16..20].copy_from_slice(&(BS as u32).to_le_bytes());
    v[20] = 1;
    v[24..28].copy_from_slice(&((index_end as u32) | 0x8000_0000).to_le_bytes());
    v[28..32].copy_from_slice(&(data_end as u32).to_le_bytes());
    v.extend_from_slice(&[0u8; BS]);
    v
}

/// Fuzzing **without external `cargo-fuzz`**: feed mutated/malformed inputs to
/// the parser; it must never **panic** (errors are fine). P1 "Añadir fuzzing
/// del parser". (`cargo-fuzz` itself isn't installed / vendored here.)
#[test]
fn parser_never_panics_on_malformed_input() {
    let dir = unique_dir("fuzz");
    fs::create_dir_all(&dir).unwrap();
    let baseline = baseline_zso();
    let mut state: u64 = 0xDEAD_BEEF;

    for iteration in 0..200 {
        let mut data = baseline.clone();

        // choose a mutation strategy
        match iteration % 5 {
            0 => {
                // random byte flips
                let flips = (next(&mut state) % 16) + 1;
                for _ in 0..flips {
                    let i = (next(&mut state) as usize) % data.len();
                    data[i] = next(&mut state) as u8;
                }
            }
            1 => {
                // truncate
                let cut = (next(&mut state) as usize) % data.len();
                data.truncate(cut);
            }
            2 => {
                // append garbage
                let extra = (next(&mut state) % 64) as usize;
                for _ in 0..extra {
                    data.push(next(&mut state) as u8);
                }
            }
            3 => {
                // scribble a field (size/shift/block_size/version) with a huge value
                let val = next(&mut state).to_le_bytes();
                let field = [8usize, 16, 20, 4];
                let off = field[(next(&mut state) as usize) % field.len()];
                let end = (off + 8).min(data.len());
                data[off..end].copy_from_slice(&val[..end - off]);
            }
            _ => {
                // random bytes with ZISO magic kept
                for b in data.iter_mut().skip(4) {
                    *b = next(&mut state) as u8;
                }
            }
        }

        let input = dir.join("fuzz.zso");
        let output = dir.join("fuzz.iso");
        fs::write(&input, &data).unwrap();

        let out = Command::new(ziso())
            .args([input.to_str().unwrap(), output.to_str().unwrap(), "--force"])
            .output()
            .unwrap();

        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !combined.contains("panicked"),
            "iteration {iteration}: parser panicked!\n{combined}"
        );
        // no leftover atomic temp on any outcome
        assert!(
            !fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .any(|name| name.to_string_lossy().starts_with("fuzz.iso.tmp")),
            "leftover temp at iteration {iteration}"
        );
    }

    fs::remove_dir_all(&dir).unwrap();
}
