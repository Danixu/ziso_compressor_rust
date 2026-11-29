//! Coverage for the P3 UX options `--quiet`, `--check` and `--verify`.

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
    std::env::temp_dir().join(format!("ziso-ux-{}-{}", std::process::id(), nanos))
}

fn input_bytes(len: usize) -> Vec<u8> {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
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
fn quiet_suppresses_output_but_still_compresses() {
    let dir = unique_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.iso");
    let output = dir.join("out.zso");
    let data = input_bytes(256 * 1024);
    std::fs::write(&input, &data).unwrap();

    let result = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            output.to_str().unwrap(),
            "--force",
            "--quiet",
            "--threads",
            "2",
        ])
        .output()
        .unwrap();

    assert!(result.status.success(), "compression failed");
    assert!(
        result.stdout.is_empty() && result.stderr.is_empty(),
        "--quiet still printed: {:?} {:?}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(output.exists() && std::fs::metadata(&output).unwrap().len() > 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_validates_zso_without_extracting() {
    let dir = unique_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.iso");
    let zso = dir.join("out.zso");
    std::fs::write(&input, input_bytes(256 * 1024)).unwrap();

    let make = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            zso.to_str().unwrap(),
            "--force",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert!(make.success());

    let check = Command::new(ziso())
        .args([zso.to_str().unwrap(), "--check", "--quiet"])
        .status()
        .unwrap();
    assert!(check.success(), "valid ZSO rejected by --check");

    let bad = Command::new(ziso())
        .args([input.to_str().unwrap(), "--check", "--quiet"])
        .status()
        .unwrap();
    assert!(!bad.success(), "--check accepted a non-ZSO file");

    // No throwaway output must be left behind.
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        2,
        "--check left a temporary file"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_works_for_compression_and_decompression() {
    let dir = unique_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("in.iso");
    let zso = dir.join("out.zso");
    let restored = dir.join("restored.iso");
    let data = input_bytes(512 * 1024);
    std::fs::write(&input, &data).unwrap();

    let compress = Command::new(ziso())
        .args([
            input.to_str().unwrap(),
            zso.to_str().unwrap(),
            "--force",
            "--verify",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert!(compress.success(), "--verify failed on compression");

    let decompress = Command::new(ziso())
        .args([
            zso.to_str().unwrap(),
            restored.to_str().unwrap(),
            "--force",
            "--verify",
            "--quiet",
        ])
        .status()
        .unwrap();
    assert!(decompress.success(), "--verify failed on decompression");
    assert_eq!(std::fs::read(&restored).unwrap(), data);

    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        3,
        "--verify left scratch files behind"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
